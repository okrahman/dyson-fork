//! Importers: tool calls, findings, retest verdicts and run links, read by
//! cursor from each source's own durable record. Glitch calls them on a
//! timer and at run end; nothing here depends on the Glitch binary.
//!
//! Every imported event carries a `source_key`, unique per investigation
//! and checked under the write lock, so a lost cursor file only causes a
//! rescan. Cursors live in one JSON file in the hidden state directory and
//! are saved after the ledger accepted the batch they describe.

mod redact;
mod runs;
mod sources;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::ledger::{Ledger, write_atomically};
use crate::model::{Draft, Event, EventKind};
use crate::viewer::Caller;

pub use redact::{allowlist, scrub};

/// Bounds on what one import may add.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportLimits {
    /// Tool events per run; then one `capture_gap`.
    pub tool_events_per_run: u64,
    /// Rows per native read (one ledger batch, one fsync, each).
    pub rows_per_batch: u32,
}

impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            tool_events_per_run: 20_000,
            // Small enough that a batch holds the investigation's write
            // lock only briefly: socket requests wait on it.
            rows_per_batch: 200,
        }
    }
}

/// Where imported events go: one investigation of one user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportTarget {
    pub user_id: String,
    pub investigation: String,
}

/// A run as `run.json` records it, and its directory.
#[derive(Debug, Clone, PartialEq)]
pub struct RunInfo {
    pub id: String,
    pub harness: String,
    pub target: String,
    pub params: Value,
    /// `<kb/testing>/<run-id>`.
    pub dir: PathBuf,
    /// `run.json` `status` when known (`completed`, `findings`, ...).
    pub status: Option<String>,
}

/// What one import call did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    /// New events appended.
    pub appended: usize,
    /// Events the ledger already had (a rescan).
    pub existing: usize,
    /// `capture_gap` events among the appended.
    pub gaps: usize,
    /// Why something was not imported, for logs.
    pub notes: Vec<String>,
}

impl ImportReport {
    fn absorb(&mut self, other: ImportReport) {
        self.appended += other.appended;
        self.existing += other.existing;
        self.gaps += other.gaps;
        self.notes.extend(other.notes);
    }
}

/// One capture cursor as a viewer sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CursorView {
    pub key: String,
    /// `glitch`, `strix` or `mantis`.
    pub source: String,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub scan_id: Option<String>,
    pub investigation: String,
    /// `{"seq", "open_calls"}` (parent agent) or `{"native", "open_calls"}`.
    pub position: Value,
    /// When the cursor last moved in this process; `None` since a restart.
    pub read_at: Option<String>,
}

/// The importer: a ledger and a cursor file.
pub struct Importer {
    pub(crate) ledger: Arc<Ledger>,
    cursors_path: PathBuf,
    cursors: Mutex<BTreeMap<String, Value>>,
    /// When each cursor last moved (this process only).
    read_at: Mutex<BTreeMap<String, String>>,
    pub(crate) limits: ImportLimits,
    /// One import at a time per importer: cursors are read, advanced and
    /// saved without interleaving.
    pub(crate) serial: tokio::sync::Mutex<()>,
}

/// A source key of at most 512 bytes: long native IDs are hashed.
pub(crate) fn source_key(parts: &[&str]) -> String {
    let key = parts.join(":");
    if key.len() <= 400 && !key.chars().any(char::is_control) {
        return key;
    }
    format!(
        "{}:h:{}",
        parts[0],
        hex::encode(Sha256::digest(key.as_bytes()))
    )
}

/// A plain short label, or its hash.
pub(crate) fn label(text: &str, max: usize) -> String {
    if !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control) {
        text.to_owned()
    } else {
        format!("h:{}", &hex::encode(Sha256::digest(text.as_bytes()))[..32])
    }
}

/// Unix seconds as RFC 3339 with milliseconds.
pub(crate) fn unix_time(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let millis = (seconds * 1000.0).round() as i64;
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// The fields of one `tool_call` event, before redaction.
pub(crate) struct CallRecord<'a> {
    pub source: &'a str,
    pub run_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub scan_id: Option<&'a str>,
    pub native_session: Option<String>,
    pub call_id: &'a str,
    pub tool: &'a str,
    pub status: &'a str,
    pub call_at: Option<String>,
    pub result_at: Option<String>,
    pub arguments: Option<&'a Value>,
    /// `(excerpt source text, truncated, size, sha256)`.
    pub result: Option<(String, bool, u64, String)>,
}

pub(crate) fn tool_call_draft(record: &CallRecord<'_>, key: String) -> Draft {
    let (arguments, content_state, withheld) =
        redact::arguments(record.source, record.tool, record.arguments);
    let mut data = json!({
        "source": record.source,
        "call_id": label(record.call_id, 256),
        "tool": label(record.tool, 128),
        "status": record.status,
        "arguments": Value::Object(arguments),
        "content_state": content_state,
    });
    let set = |data: &mut Value, key: &str, value: Option<String>| {
        if let Some(value) = value {
            data[key] = json!(value);
        }
    };
    set(&mut data, "run_id", record.run_id.map(str::to_owned));
    set(
        &mut data,
        "session_id",
        record.session_id.map(str::to_owned),
    );
    set(&mut data, "scan_id", record.scan_id.map(str::to_owned));
    set(
        &mut data,
        "native_session",
        record.native_session.as_deref().map(|s| label(s, 256)),
    );
    set(&mut data, "call_at", record.call_at.clone());
    set(&mut data, "result_at", record.result_at.clone());
    set(&mut data, "withheld_reason", withheld.map(str::to_owned));
    if let Some((text, truncated, size, sha)) = &record.result {
        data["result_excerpt"] = json!(redact::excerpt(text, *truncated));
        data["result_size"] = json!(size);
        data["result_sha256"] = json!(sha);
    }
    let mut draft = Draft::new(EventKind::ToolCall, "")
        .with_data(data)
        .with_source_key(key);
    draft.native_at = record.result_at.clone().or_else(|| record.call_at.clone());
    draft
}

pub(crate) fn gap_draft(source: &str, reason: &str, key: String) -> Draft {
    let mut reason: String = reason.chars().take(500).collect();
    reason = reason.replace(char::is_control, " ");
    Draft::new(EventKind::CaptureGap, reason.clone())
        .with_data(json!({"source": source, "reason": reason}))
        .with_source_key(key)
}

impl Importer {
    /// `cursors` is `<state dir>/cursors.json`; a missing or unreadable
    /// file starts every source from zero.
    pub fn new(ledger: Arc<Ledger>, cursors: PathBuf, limits: ImportLimits) -> Self {
        let loaded: BTreeMap<String, Value> = std::fs::read(&cursors)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            ledger,
            cursors_path: cursors,
            cursors: Mutex::new(loaded),
            read_at: Mutex::new(BTreeMap::new()),
            limits,
            serial: tokio::sync::Mutex::new(()),
        }
    }

    pub(crate) fn cursor(&self, key: &str) -> Option<Value> {
        self.cursors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    /// Advance one cursor and save the file.
    pub(crate) fn set_cursor(&self, key: &str, value: Value) -> Result<()> {
        self.read_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_owned(), crate::ids::now());
        let snapshot = {
            let mut cursors = self.cursors.lock().unwrap_or_else(|e| e.into_inner());
            cursors.insert(key.to_owned(), value);
            serde_json::to_vec(&*cursors)?
        };
        if let (Some(dir), Some(name)) = (
            self.cursors_path.parent(),
            self.cursors_path.file_name().and_then(|name| name.to_str()),
        ) {
            std::fs::create_dir_all(dir)?;
            write_atomically(dir, name, &snapshot)?;
        }
        Ok(())
    }

    /// The capture cursors of every source whose investigation `viewer`
    /// may read: where each import stands, never what it holds (open
    /// calls are counted, not shown).
    pub fn cursors_for(&self, viewer: &crate::viewer::Viewer) -> Vec<CursorView> {
        let cursors = self
            .cursors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let read_at = self
            .read_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut out = Vec::new();
        for (key, value) in cursors {
            let parts: Vec<&str> = key.split(':').collect();
            let (source, run_id, session_id, scan_id) = match parts.as_slice() {
                ["glitch", session] => ("glitch", None, Some(*session), None),
                ["strix", run, ..] => ("strix", Some(*run), None, None),
                ["mantis", run] => ("mantis", Some(*run), None, None),
                ["mantis", run, "scan", scan] => ("mantis", Some(*run), None, Some(*scan)),
                _ => continue,
            };
            let investigation = match (run_id, session_id) {
                (Some(run), _) => self
                    .ledger
                    .facts()
                    .run(run)
                    .and_then(|fact| fact.investigation),
                (_, Some(session)) => self
                    .ledger
                    .facts()
                    .session(session)
                    .and_then(|fact| fact.investigation),
                _ => None,
            };
            let Some(investigation) =
                investigation.filter(|id| self.ledger.visible(viewer, id).is_ok())
            else {
                continue;
            };
            let open_calls = value
                .get("open")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let position = match source {
                "glitch" => json!({"seq": value.get("seq"), "open_calls": open_calls}),
                _ => json!({"native": value.get("native"), "open_calls": open_calls}),
            };
            out.push(CursorView {
                read_at: read_at.get(&key).cloned(),
                key: key.clone(),
                source: source.to_owned(),
                run_id: run_id.map(str::to_owned),
                session_id: session_id.map(str::to_owned),
                scan_id: scan_id.map(str::to_owned),
                investigation,
                position,
            });
        }
        out
    }

    pub(crate) fn importer(target: &ImportTarget, source: &str) -> Result<Caller> {
        Caller::importer(&target.user_id, source, &target.investigation)
    }

    /// Append a batch, counting new and existing events. A conflict on
    /// one item (a finding key someone else already used) does not fail
    /// the rest: that item is skipped and one `capture_gap` names its key.
    pub(crate) async fn append(
        &self,
        caller: &Caller,
        target: &ImportTarget,
        drafts: Vec<Draft>,
    ) -> Result<(ImportReport, Vec<Event>)> {
        if drafts.is_empty() {
            return Ok((ImportReport::default(), Vec::new()));
        }
        match self.append_all(caller, target, drafts.clone()).await {
            Err(crate::error::LedgerError::Conflict(_)) => {}
            other => return other,
        }
        let mut report = ImportReport::default();
        let mut events = Vec::new();
        for draft in drafts {
            let key = draft.source_key.clone().unwrap_or_default();
            match self.append_all(caller, target, vec![draft]).await {
                Ok((one, mut appended)) => {
                    report.absorb(one);
                    events.append(&mut appended);
                }
                Err(crate::error::LedgerError::Conflict(message)) => {
                    let gap = gap_draft(
                        caller.actor().source.as_deref().unwrap_or("glitch"),
                        &format!("Not imported: {message} (source key {})", label(&key, 300)),
                        source_key(&["conflict", &key]),
                    );
                    let (one, mut appended) = self.append_all(caller, target, vec![gap]).await?;
                    report.absorb(one);
                    events.append(&mut appended);
                }
                Err(error) => return Err(error),
            }
        }
        Ok((report, events))
    }

    async fn append_all(
        &self,
        caller: &Caller,
        target: &ImportTarget,
        drafts: Vec<Draft>,
    ) -> Result<(ImportReport, Vec<Event>)> {
        let mut report = ImportReport::default();
        let keys: Vec<Option<String>> = drafts
            .iter()
            .map(|draft| draft.source_key.clone())
            .collect();
        let before = self
            .ledger
            .events_with_source_keys(&target.investigation, &keys)
            .await?;
        let events = self
            .ledger
            .append_batch(caller, &target.investigation, drafts)
            .await?;
        for event in &events {
            if event
                .source_key
                .as_ref()
                .is_some_and(|key| before.contains(key))
            {
                report.existing += 1;
            } else {
                report.appended += 1;
                if event.kind == EventKind::CaptureGap {
                    report.gaps += 1;
                }
            }
        }
        Ok((report, events))
    }

    /// Tool events already recorded for a run by the native importers.
    pub(crate) async fn tool_events(&self, target: &ImportTarget, run_id: &str) -> Result<u64> {
        self.ledger
            .count_run_tool_calls(&target.investigation, run_id)
            .await
    }
}

impl Ledger {
    /// Which of these source keys the investigation already holds.
    pub(crate) async fn events_with_source_keys(
        &self,
        investigation: &str,
        keys: &[Option<String>],
    ) -> Result<std::collections::BTreeSet<String>> {
        let keys: Vec<&String> = keys.iter().flatten().collect();
        if keys.is_empty() {
            return Ok(std::collections::BTreeSet::default());
        }
        let found: Vec<String> = sqlx::query_scalar(
            "SELECT source_key FROM events WHERE inv = ?
               AND source_key IN (SELECT value FROM json_each(?))",
        )
        .bind(investigation)
        .bind(serde_json::to_string(&keys)?)
        .fetch_all(&self.index.pool)
        .await?;
        Ok(found.into_iter().collect())
    }

    pub(crate) async fn count_run_tool_calls(
        &self,
        investigation: &str,
        run_id: &str,
    ) -> Result<u64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE inv = ? AND kind = 'tool_call'
               AND json_extract(line, '$.data.run_id') = ?
               AND json_extract(line, '$.data.source') != 'glitch'",
        )
        .bind(investigation)
        .bind(run_id)
        .fetch_one(&self.index.pool)
        .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}
