//! What the mirror holds, from the sidecar's receipts.
//!
//! `GET /mirror/status?prefix=kb/ledger/` answers, among other fields,
//! `receipts` (`{"kb/ledger/...": {"len", "sha256"}}`: the last body Swarm
//! accepted for each file), `diverged` (`["workspace/kb/ledger/..."]`:
//! uploads Swarm refused) and `restore` (`pending`, `complete`,
//! `not_applicable`). From those this module computes each
//! investigation's `mirrored_through_seq`, records refused segments,
//! maps `restore` to the start gate's signal, and lets a deleted
//! investigation's segments go only once Swarm holds its deleted manifest.
//!
//! Durability is never inferred from file age, a local write or the
//! sidecar's pass-level `fully_mirrored`: no verified receipt, no watermark.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{LedgerError, Result};
use crate::ledger::{Ledger, RestoreSignal};
use crate::segment;
use crate::viewer::Viewer;

/// Where ledger paths start inside a workspace path.
const LEDGER_PREFIX: &str = "kb/ledger/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub len: u64,
    pub sha256: String,
}

/// The ledger part of the sidecar's `/mirror/status`, with every path made
/// relative to the ledger root (`users/<key>/investigations/<id>/<file>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MirrorStatus {
    pub receipts: BTreeMap<String, Receipt>,
    pub diverged: Vec<String>,
    /// `pending`, `complete`, `not_applicable`, or absent.
    pub restore: Option<String>,
    /// Changes each time a replay completes; persisted with the volume.
    pub restore_id: Option<String>,
    /// Swarm has configured the sidecar since it started. Until then a
    /// snapshot-restored volume still shows the snapshot's old status.
    pub configured_since_start: bool,
}

/// A workspace path (`kb/ledger/...`, `workspace/kb/ledger/...`) relative
/// to the ledger root, or `None` for anything outside it.
fn ledger_path(path: &str) -> Option<String> {
    let path = path.strip_prefix("workspace/").unwrap_or(path);
    let rest = path.strip_prefix(LEDGER_PREFIX)?;
    (!rest.is_empty()
        && !rest
            .split('/')
            .any(|part| part.is_empty() || part == ".." || part == "."))
    .then(|| rest.to_owned())
}

impl MirrorStatus {
    /// Parse the sidecar's JSON. Unknown fields are ignored; malformed
    /// receipts are dropped (they then count as absent).
    pub fn parse(body: &Value) -> Self {
        let mut status = Self::default();
        if let Some(receipts) = body.get("receipts").and_then(Value::as_object) {
            for (path, receipt) in receipts {
                let (Some(path), Ok(receipt)) = (
                    ledger_path(path),
                    serde_json::from_value::<Receipt>(receipt.clone()),
                ) else {
                    continue;
                };
                status.receipts.insert(path, receipt);
            }
        }
        status.diverged = body
            .get("diverged")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(ledger_path)
            .collect();
        status.restore = body
            .get("restore")
            .and_then(Value::as_str)
            .map(str::to_owned);
        status.configured_since_start = body
            .get("configured_since_start")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        status.restore_id = body
            .get("restore_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .map(str::to_owned);
        status
    }

    /// The start gate's signal. Anything unrecognised waits, and so does
    /// `complete` without a `restore_id` (it could not tell a reused
    /// volume from a replayed one).
    pub fn restore_signal(&self) -> RestoreSignal {
        if !self.configured_since_start {
            return RestoreSignal::Pending;
        }
        match self.restore.as_deref() {
            Some("complete") => match &self.restore_id {
                Some(restore_id) => RestoreSignal::Complete {
                    restore_id: restore_id.clone(),
                },
                None => RestoreSignal::Pending,
            },
            Some("not_applicable") => RestoreSignal::NotApplicable,
            _ => RestoreSignal::Pending,
        }
    }
}

/// One investigation's durable copy, as far as receipts prove it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MirrorView {
    pub investigation: String,
    pub last_seq: u64,
    /// `None`: mirror status unknown (no status yet, no receipt, or a
    /// receipt that does not match the local prefix).
    pub mirrored_through_seq: Option<u64>,
    /// Segments Swarm refused: not in the durable copy.
    pub not_durable: Vec<String>,
}

/// What a cached watermark was computed from: the receipts under one
/// investigation (`path, len, sha256`) and the local bytes of its segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatermarkKey {
    receipts: Vec<(String, u64, String)>,
    local: u64,
}

/// What applying one status did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Applied {
    pub gate_writable: bool,
    /// `recovery` events written for newly refused segments.
    pub refused: Vec<String>,
    /// Deleted investigations whose segments were removed.
    pub purged: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The highest history `seq` the receipts prove durable for one
/// investigation directory: history segments in order, each receipt
/// checked against the local prefix of its length; the watermark stops at
/// the first segment not wholly covered.
#[allow(clippy::naive_bytecount)]
pub(crate) fn watermark(
    dir: &std::path::Path,
    investigation: &str,
    relative_dir: &str,
    receipts: &BTreeMap<String, Receipt>,
) -> Result<Option<u64>> {
    let verified = segment::verify(dir, investigation)?;
    let mut through: Option<u64> = None;
    for state in verified.segments.iter().filter(|s| s.history_lines > 0) {
        let Some(receipt) = receipts.get(&format!("{relative_dir}/{}", state.name)) else {
            break;
        };
        let bytes = std::fs::read(dir.join(&state.name))?;
        let Ok(len) = usize::try_from(receipt.len) else {
            break;
        };
        if len > bytes.len() || sha256_hex(&bytes[..len]) != receipt.sha256 {
            // Swarm holds bytes that are not a prefix of ours.
            break;
        }
        let complete = bytes[..len].iter().filter(|&&b| b == b'\n').count() as u64;
        let covered = complete.min(state.history_lines);
        let first = state.first_seq.unwrap_or(1);
        if covered == 0 {
            through = Some(through.unwrap_or(first.saturating_sub(1)));
            break;
        }
        through = Some(first + covered - 1);
        if covered < state.history_lines {
            break;
        }
    }
    Ok(through)
}

impl Ledger {
    /// Remember the sidecar's latest status and act on it: open the gate
    /// on its restore signal (if still closed), record refused segments,
    /// and purge deleted investigations whose deleted manifest Swarm holds.
    pub async fn apply_mirror_status(&self, status: MirrorStatus) -> Result<Applied> {
        let mut applied = Applied::default();
        if self.gate().writable()
            && let Some(reason) = self.close_reason(&status)
        {
            tracing::warn!(%reason, "ledger: the start gate is closed again");
            self.close_gate(reason).await;
        }
        if !self.gate().writable() {
            self.open_gate(status.restore_signal()).await?;
        }
        applied.gate_writable = self.gate().writable();
        *self.mirror.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.clone());
        if !applied.gate_writable {
            return Ok(applied);
        }
        for path in &status.diverged {
            if segment::parse_segment_name(path.rsplit('/').next().unwrap_or_default()).is_none() {
                continue;
            }
            match self.upload_refused(path).await {
                Ok(Some(_)) => applied.refused.push(path.clone()),
                Ok(None) | Err(LedgerError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        for id in self.internal_pending_purges() {
            let Some(inv) = self.all().into_iter().find(|inv| inv.id == id) else {
                continue;
            };
            let relative = format!("users/{}/investigations/{id}/manifest.json", inv.user_key);
            let manifest = std::fs::read(inv.dir.join("manifest.json"))?;
            let held = status.receipts.get(&relative).is_some_and(|receipt| {
                receipt.len == manifest.len() as u64 && receipt.sha256 == sha256_hex(&manifest)
            });
            if held {
                self.purge(&id).await?;
                applied.purged.push(id);
            }
        }
        Ok(applied)
    }

    /// Why an open gate must close on this status, if it must: a replay is
    /// under way (`restore: pending`), a replay completed that the epoch
    /// token does not record, or the sidecar has not been configured since
    /// a boot other than the one that wrote the token.
    fn close_reason(&self, status: &MirrorStatus) -> Option<String> {
        let (restore_id, boot_id) = self.token_ids().unwrap_or((None, None));
        if status.restore.as_deref() == Some("pending") {
            return Some("the sidecar reports a replay of this volume in progress".into());
        }
        if status.restore.as_deref() == Some("complete")
            && status.restore_id.is_some()
            && status.restore_id != restore_id
        {
            return Some("a replay completed on this volume since the ledger opened".into());
        }
        if !status.configured_since_start && boot_id.as_deref() != Some(self.boot_id()) {
            return Some("the sidecar has not been configured since this boot".into());
        }
        None
    }

    /// The durable copy of one investigation, from the latest status.
    pub async fn mirror_view(&self, viewer: &Viewer, id: &str) -> Result<MirrorView> {
        let inv = self.visible(viewer, id)?;
        let (last_seq, local) = {
            let writer = inv.writer.lock().await;
            (writer.last_seq, writer.bytes)
        };
        let status = self
            .mirror
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let relative = format!("users/{}/investigations/{}", inv.user_key, inv.id);
        let mirrored_through_seq = match &status {
            Some(status) => {
                let prefix = format!("{relative}/");
                let receipts: BTreeMap<String, Receipt> = status
                    .receipts
                    .iter()
                    .filter(|(path, _)| path.starts_with(&prefix))
                    .map(|(path, receipt)| (path.clone(), receipt.clone()))
                    .collect();
                let key = WatermarkKey {
                    receipts: receipts
                        .iter()
                        .map(|(path, r)| (path.clone(), r.len, r.sha256.clone()))
                        .collect(),
                    local,
                };
                let cached = self
                    .watermarks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&inv.id)
                    .filter(|(seen, _)| *seen == key)
                    .map(|(_, through)| *through);
                match cached {
                    Some(through) => through,
                    None => {
                        let (dir, id) = (inv.dir.clone(), inv.id.clone());
                        let through = tokio::task::spawn_blocking(move || {
                            watermark(&dir, &id, &relative, &receipts)
                        })
                        .await
                        .map_err(|_| {
                            LedgerError::Io(std::io::Error::other("watermark task failed"))
                        })??;
                        self.watermarks
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(inv.id.clone(), (key, through));
                        through
                    }
                }
            }
            None => None,
        };
        Ok(MirrorView {
            investigation: inv.id.clone(),
            last_seq,
            mirrored_through_seq,
            not_durable: inv.integrity().refused,
        })
    }
}

/// Poll the sidecar every `interval` and apply what it says, until
/// `shutdown` resolves. `fetch` returns the JSON body of
/// `GET /mirror/status?prefix=kb/ledger/`; a failed fetch changes nothing.
pub async fn poll_mirror<F, Fut, S>(ledger: Arc<Ledger>, fetch: F, interval: Duration, shutdown: S)
where
    F: Fn() -> Fut,
    Fut: Future<Output = std::result::Result<Value, String>>,
    S: Future<Output = ()>,
{
    tokio::pin!(shutdown);
    loop {
        match fetch().await {
            Ok(body) => {
                if let Err(error) = ledger.apply_mirror_status(MirrorStatus::parse(&body)).await {
                    tracing::warn!(%error, "applying the mirror status failed");
                }
            }
            Err(error) => tracing::debug!(%error, "mirror status unavailable"),
        }
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(interval) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn paths_are_made_relative_to_the_ledger_root() {
        let status = MirrorStatus::parse(&json!({
            "receipts": {
                "kb/ledger/users/a/investigations/b/events-1-000001.jsonl": {"len": 3, "sha256": "x"},
                "kb/testing/run/report.md": {"len": 1, "sha256": "y"},
                "kb/ledger/../etc": {"len": 1, "sha256": "z"},
                "kb/ledger/users/a/bad": {"len": "x"},
            },
            "diverged": ["workspace/kb/ledger/users/a/investigations/b/events-1-000002.jsonl", "chats/x"],
            "restore": "complete",
            "restore_id": "r-1",
            "configured_since_start": true,
        }));
        assert_eq!(
            status.receipts.keys().collect::<Vec<_>>(),
            ["users/a/investigations/b/events-1-000001.jsonl"]
        );
        assert_eq!(
            status.diverged,
            ["users/a/investigations/b/events-1-000002.jsonl"]
        );
        assert_eq!(
            status.restore_signal(),
            RestoreSignal::Complete {
                restore_id: "r-1".into()
            }
        );
        assert_eq!(
            MirrorStatus::parse(&json!({"restore": "complete", "configured_since_start": true}))
                .restore_signal(),
            RestoreSignal::Pending
        );
        // Not configured since start: the status may be a snapshot's.
        assert_eq!(
            MirrorStatus::parse(&json!({"restore": "complete", "restore_id": "r-1"}))
                .restore_signal(),
            RestoreSignal::Pending
        );
        assert_eq!(
            MirrorStatus::parse(
                &json!({"restore": "not_applicable", "configured_since_start": true})
            )
            .restore_signal(),
            RestoreSignal::NotApplicable
        );
        assert_eq!(
            MirrorStatus::parse(&json!({"restore": "pending"})).restore_signal(),
            RestoreSignal::Pending
        );
        assert_eq!(
            MirrorStatus::parse(&json!({})).restore_signal(),
            RestoreSignal::Pending
        );
    }
}
