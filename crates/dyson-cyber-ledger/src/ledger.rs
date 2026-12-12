//! The ledger: investigations on disk, the start gate, and every read.
//! Writes are in `write.rs`, search in `search.rs`.
//!
//! Layout under the ledger root (`/workspace/kb/ledger`):
//!
//! ```text
//! users/<user-key>/investigations/<id>/manifest.json
//! users/<user-key>/investigations/<id>/events-<epoch>-<nnnnnn>.jsonl
//! ```
//!
//! and in the hidden state directory (`/workspace/.glitch-ledger`, never
//! mirrored): `epoch`, this volume's epoch token; `replay.lock` and
//! `replay.gen`, shared with the sidecar while it replays the ledger
//! (see [`crate::replay`]). The index lives at a
//! caller-supplied path, normally in the same hidden directory.
//!
//! The ledger opens read-only. [`Ledger::open_gate`] makes it writable when
//! the epoch token matches what the segments show (an ordinary restart on
//! the same volume) or when the caller passes a restore signal that is not
//! [`RestoreSignal::Pending`] (a new volume).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::error::{LedgerError, Result};
use crate::findings::{FindingView, RunFacts, fold};
use crate::ids::{EventId, user_key, valid_id, valid_instance_id};
use crate::index::{Index, LinkRow, TargetRow};
use crate::model::{Event, EventKind};
use crate::segment::{self, Active, Orphan, Verified};
use crate::viewer::Viewer;

/// Size limits and quotas. The defaults are the design's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Rotate when the active segment reaches this many bytes.
    pub segment_bytes: u64,
    /// Segments per investigation.
    pub investigation_bytes: u64,
    /// Ledger per VM.
    pub root_bytes: u64,
    /// Headroom over a quota kept for `recovery` and `capture_gap`, so a
    /// full ledger can still say why it stopped.
    pub reserve_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            segment_bytes: 256 * 1024,
            investigation_bytes: 32 * 1024 * 1024,
            root_bytes: 128 * 1024 * 1024,
            reserve_bytes: 64 * 1024,
        }
    }
}

pub struct Config {
    /// `/workspace/kb/ledger`.
    pub root: PathBuf,
    /// `/workspace/.glitch-ledger`: holds the `epoch` token. Never mirrored.
    pub state_dir: PathBuf,
    /// `/workspace/.glitch-ledger/index.sqlite`.
    pub index_path: PathBuf,
    /// This VM's Swarm instance ID; part of every new event ID.
    pub instance_id: String,
    pub facts: Arc<dyn RunFacts>,
    pub limits: Limits,
    /// This boot of the VM (production: `/proc/sys/kernel/random/boot_id`).
    /// A token written in the same boot is trusted without a restore
    /// signal: that is a Glitch restart, not a new volume.
    pub boot_id: String,
}

/// What the sidecar says about replay, passed in by the caller. The ledger
/// never talks to the sidecar itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreSignal {
    /// Replay has not reported yet: the ledger stays read-only.
    Pending,
    /// `restore: complete`, with the sidecar's `restore_id` (changes each
    /// time a replay completes, persisted with the volume).
    Complete { restore_id: String },
    /// `restore: not_applicable` (nothing was replayed onto this volume).
    NotApplicable,
    /// The operator chose to open the ledger without a restore signal; the
    /// `recovery` event records who.
    OperatorOverride { user_id: String },
}

impl RestoreSignal {
    pub(crate) fn label(&self) -> Option<&'static str> {
        match self {
            Self::Pending => None,
            Self::Complete { .. } => Some("complete"),
            Self::NotApplicable => Some("not_applicable"),
            Self::OperatorOverride { .. } => Some("operator_override"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Gate {
    ReadOnly { reason: String },
    Writable { epoch: u64, same_volume: bool },
}

impl Gate {
    pub fn writable(&self) -> bool {
        matches!(self, Self::Writable { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub id: String,
    pub schema: u32,
    pub instance_id: String,
    pub user_id: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Token {
    epoch: u64,
    /// The Swarm instance that wrote the token. A clone of this volume
    /// under another instance is a new volume, whatever the restore signal.
    #[serde(default)]
    instance_id: Option<String>,
    /// The `restore_id` of the replay this volume was opened after, if any.
    #[serde(default)]
    restore_id: Option<String>,
    /// The boot that wrote the token.
    #[serde(default)]
    boot_id: Option<String>,
}

/// One investigation's writer state, behind its lock.
pub(crate) struct Writer {
    /// The epoch new events are written in; 0 until the gate opens.
    pub epoch: u64,
    pub last_seq: u64,
    pub last_hash: String,
    pub last_kind: Option<EventKind>,
    pub active: Option<Active>,
    pub next_number: u64,
    pub bytes: u64,
    /// Highest epoch anywhere in this investigation's files.
    pub max_epoch: u64,
    /// The segment the history ends in, if it may take more lines.
    pub open_tail: Option<String>,
    /// Issues already stated in a `recovery` event.
    pub reported: HashSet<String>,
    /// Segments Swarm refused: never appended to again.
    pub refused: BTreeSet<String>,
    /// The index missed an append; rebuild before the next one.
    pub index_dirty: bool,
    pub ready: bool,
}

/// What verification found, for views and for the next recovery event.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Integrity {
    pub orphans: Vec<Orphan>,
    pub torn: Vec<String>,
    pub refused: Vec<String>,
}

pub(crate) struct Inv {
    pub id: String,
    pub user_id: String,
    pub user_key: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub writer: tokio::sync::Mutex<Writer>,
    pub seq: watch::Sender<u64>,
    pub deleted: AtomicBool,
    pub integrity: Mutex<Integrity>,
}

impl Inv {
    pub fn integrity(&self) -> Integrity {
        self.integrity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// An investigation as a viewer sees it.
#[derive(Debug, Clone, Serialize)]
pub struct InvestigationView {
    pub id: String,
    pub user_id: String,
    pub instance_id: String,
    pub created_at: String,
    pub title: Option<String>,
    pub target_description: Option<String>,
    pub program: Option<String>,
    pub epoch: u64,
    pub last_seq: u64,
    pub bytes: u64,
    /// Segments, orphaned events outside the history, torn tails and
    /// segments Swarm refused ("not in the durable copy").
    pub integrity: Integrity,
}

#[derive(Debug, Clone, Serialize)]
pub struct TargetView {
    pub id: String,
    pub investigation: String,
    #[serde(flatten)]
    pub key: crate::targets::TargetKey,
    pub display: String,
    pub aliases: Vec<LinkRow>,
    pub relations: Vec<LinkRow>,
}

/// One user's view of the ledger's status.
#[derive(Debug, Clone, Serialize)]
pub struct UserStatus {
    pub gate: Gate,
    pub investigations: usize,
    /// Bytes of this user's investigations.
    pub bytes: u64,
    pub investigation_quota: u64,
    /// The VM-wide quota is at least 90% used.
    pub ledger_nearly_full: bool,
    pub ledger_full: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerStatus {
    pub gate: Gate,
    pub volume_epoch: u64,
    pub bytes: u64,
    pub root_quota: u64,
    pub investigation_quota: u64,
}

pub struct Ledger {
    pub(crate) config: Config,
    pub(crate) index: Index,
    pub(crate) gate: RwLock<Gate>,
    pub(crate) gate_lock: tokio::sync::Mutex<()>,
    pub(crate) invs: RwLock<HashMap<String, Arc<Inv>>>,
    pub(crate) root_bytes: AtomicU64,
    pub(crate) volume_epoch: AtomicU64,
    pub(crate) create_lock: tokio::sync::Mutex<()>,
    /// Write budgets of attachments, seeded from their earlier writes.
    pub(crate) attachment_budgets: Mutex<HashMap<String, Arc<crate::viewer::WriteBudget>>>,
    /// The sidecar's latest mirror status, for watermarks and purges.
    pub(crate) mirror: Mutex<Option<crate::mirror::MirrorStatus>>,
    /// The index is being rebuilt: socket requests answer 503 at once.
    pub(crate) rebuilding: AtomicBool,
    /// Every write holds this for reading; closing the gate takes it for
    /// writing, so a write in flight finishes before the close and none
    /// starts after it.
    pub(crate) writes: tokio::sync::RwLock<()>,
    /// The gate was closed by a restore status: the same-boot shortcut no
    /// longer opens it; only a restore signal (or the operator) does.
    pub(crate) reclosed: AtomicBool,
    /// Whether the gate is open, for those waiting on it.
    pub(crate) gate_changes: watch::Sender<bool>,
    /// Write budgets of parent-agent sessions, seeded from their writes.
    pub(crate) session_budgets: Mutex<HashMap<String, Arc<crate::viewer::WriteBudget>>>,
    /// `request_run` calls that reached validation, by attachment: seeded
    /// from the attachment's indexed `run_request` events (never below
    /// them) and counted in memory, refused validations included.
    pub(crate) run_request_attempts: Mutex<HashMap<String, u32>>,
    /// Test hook: the next run-request decision fails to write.
    pub(crate) fail_next_decision: AtomicBool,
    /// Watermarks by investigation, keyed by what they were computed from.
    pub(crate) watermarks: Mutex<HashMap<String, (crate::mirror::WatermarkKey, Option<u64>)>>,
    /// The replay generation the gate last opened with (see
    /// [`crate::replay`]); `None` until it first opens.
    pub(crate) replay_generation: Mutex<Option<String>>,
    /// Milliseconds added to real time by the lease clock
    /// ([`Ledger::clock`]); only [`Ledger::advance_clock`] moves it.
    pub(crate) clock_skew_ms: std::sync::atomic::AtomicI64,
}

/// Agents read a tool call's name, status and arguments; its result
/// excerpt only through [`Ledger::read_event`].
pub(crate) fn redact(viewer: &Viewer, mut event: Event) -> Event {
    if !viewer.is_operator()
        && event.kind == EventKind::ToolCall
        && let Value::Object(data) = &mut event.data
    {
        data.remove("result_excerpt");
    }
    event
}

fn read_manifest(path: &Path) -> Option<Manifest> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes)
        .map_err(|error| tracing::warn!(%error, manifest = %path.display(), "unreadable ledger manifest skipped"))
        .ok()
}

/// Every `users/<key>/investigations/<id>/manifest.json` whose key and ID
/// agree with its content.
fn scan(root: &Path) -> Vec<(PathBuf, Manifest)> {
    let mut found = Vec::new();
    let users = root.join("users");
    for user in fs::read_dir(&users).into_iter().flatten().flatten() {
        let key = user.file_name().to_string_lossy().into_owned();
        if !valid_id(&key) {
            continue;
        }
        let investigations = user.path().join("investigations");
        for entry in fs::read_dir(&investigations)
            .into_iter()
            .flatten()
            .flatten()
        {
            let id = entry.file_name().to_string_lossy().into_owned();
            if !valid_id(&id) {
                continue;
            }
            let dir = entry.path();
            let Some(manifest) = read_manifest(&dir.join("manifest.json")) else {
                continue;
            };
            if manifest.id != id || user_key(&manifest.user_id) != key {
                tracing::warn!(dir = %dir.display(), "ledger manifest does not match its path; skipped");
                continue;
            }
            found.push((dir, manifest));
        }
    }
    found
}

/// Issues a `recovery` event has already stated, and refused segments.
fn reported(history: &[(String, Event)]) -> (HashSet<String>, BTreeSet<String>) {
    let mut issues = HashSet::new();
    let mut refused = BTreeSet::new();
    for (_, event) in history
        .iter()
        .filter(|(_, e)| e.kind == EventKind::Recovery)
    {
        let strings = |key: &str| {
            event
                .data
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        issues.extend(strings("issues"));
        refused.extend(strings("refused"));
    }
    (issues, refused)
}

pub(crate) fn write_atomically(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temporary = dir.join(format!(".{name}.tmp"));
    {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&temporary, dir.join(name))?;
    fs::File::open(dir)?.sync_all()
}

impl Ledger {
    /// Open read-only: verify every investigation and bring the index up to
    /// date. Nothing is written to a segment until [`Ledger::open_gate`].
    pub async fn open(config: Config) -> Result<Self> {
        if !valid_instance_id(&config.instance_id) {
            return Err(LedgerError::invalid("Invalid instance ID"));
        }
        fs::create_dir_all(&config.root)?;
        fs::create_dir_all(&config.state_dir)?;
        let index = Index::open(&config.index_path).await?;
        let ledger = Self {
            config,
            index,
            gate: RwLock::new(Gate::ReadOnly {
                reason: "the ledger has not been started".into(),
            }),
            gate_lock: tokio::sync::Mutex::new(()),
            invs: RwLock::new(HashMap::new()),
            root_bytes: AtomicU64::new(0),
            volume_epoch: AtomicU64::new(0),
            create_lock: tokio::sync::Mutex::new(()),
            attachment_budgets: Mutex::new(HashMap::new()),
            mirror: Mutex::new(None),
            rebuilding: AtomicBool::new(false),
            writes: tokio::sync::RwLock::new(()),
            replay_generation: Mutex::new(None),
            reclosed: AtomicBool::new(false),
            gate_changes: watch::channel(false).0,
            session_budgets: Mutex::new(HashMap::new()),
            run_request_attempts: Mutex::new(HashMap::new()),
            fail_next_decision: AtomicBool::new(false),
            watermarks: Mutex::new(HashMap::new()),
            clock_skew_ms: std::sync::atomic::AtomicI64::new(0),
        };
        ledger.reload().await?;
        Ok(ledger)
    }

    pub(crate) fn limits(&self) -> Limits {
        self.config.limits
    }

    pub(crate) fn instance_id(&self) -> &str {
        &self.config.instance_id
    }

    pub(crate) fn facts(&self) -> &dyn RunFacts {
        self.config.facts.as_ref()
    }

    pub fn gate(&self) -> Gate {
        self.gate.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_gate(&self, gate: Gate) {
        let writable = gate.writable();
        *self.gate.write().unwrap_or_else(|e| e.into_inner()) = gate;
        self.gate_changes.send_replace(writable);
    }

    pub(crate) fn replay_generation(&self) -> Option<String> {
        self.replay_generation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A write found a replay running, or run since the gate opened: close
    /// at once (the caller holds the write guard, so no other write is in
    /// flight) and reopen only on a restore signal. Open segments are
    /// dropped when the gate reopens.
    pub(crate) fn replay_seen(&self) {
        if self.gate().writable() {
            tracing::warn!(
                "ledger: a state replay was seen on write; read-only until it completes"
            );
        }
        self.reclosed.store(true, Ordering::SeqCst);
        self.set_gate(Gate::ReadOnly {
            reason: crate::replay::REASON.into(),
        });
    }

    /// Whether the gate is open, now and as it changes.
    pub fn gate_changes(&self) -> watch::Receiver<bool> {
        self.gate_changes.subscribe()
    }

    /// Put the ledger back to read-only (a restore status says the volume
    /// is being, or was, replayed). Writes in flight finish first; none
    /// lands after. Reopening goes through [`Ledger::open_gate`] with a
    /// restore signal (the same-boot shortcut no longer applies).
    pub async fn close_gate(&self, reason: impl Into<String>) {
        let _serial = self.gate_lock.lock().await;
        let _writes = self.writes.write().await;
        if !self.gate().writable() {
            return;
        }
        self.reclosed.store(true, Ordering::SeqCst);
        self.set_gate(Gate::ReadOnly {
            reason: reason.into(),
        });
        for inv in self.all() {
            let mut writer = inv.writer.lock().await;
            writer.ready = false;
            if let Some(mut active) = writer.active.take() {
                let synced = tokio::task::spawn_blocking(move || active.sync()).await;
                if !matches!(synced, Ok(Ok(()))) {
                    tracing::warn!(investigation = %inv.id, "ledger: closing a segment failed");
                }
            }
        }
    }

    /// The epoch token on disk: `(restore_id, boot_id)`.
    pub(crate) fn token_ids(&self) -> Option<(Option<String>, Option<String>)> {
        let token: Token =
            serde_json::from_slice(&fs::read(self.config.state_dir.join("epoch")).ok()?).ok()?;
        Some((token.restore_id, token.boot_id))
    }

    pub(crate) fn boot_id(&self) -> &str {
        &self.config.boot_id
    }

    pub(crate) fn all(&self) -> Vec<Arc<Inv>> {
        self.invs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn insert_inv(&self, inv: Arc<Inv>) {
        self.invs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(inv.id.clone(), inv);
    }

    /// Re-read every manifest and segment from disk.
    async fn reload(&self) -> Result<()> {
        let root = self.config.root.clone();
        // File reads and hashing stay off the async workers.
        let found = tokio::task::spawn_blocking(move || {
            scan(&root)
                .into_iter()
                .map(|(dir, manifest)| {
                    let verified = segment::verify(&dir, &manifest.id);
                    (dir, manifest, verified)
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|_| LedgerError::Io(std::io::Error::other("verification task failed")))?;
        let mut invs = HashMap::new();
        let mut total = 0;
        let mut stale = Vec::new();
        for (dir, manifest, verified) in found {
            let verified = verified?;
            total += verified.bytes();
            let deleted = manifest.deleted_at.is_some();
            if !deleted && !self.index.fresh(&manifest.id, &verified.segments).await? {
                stale.push((user_key(&manifest.user_id), manifest.id.clone(), verified));
                let verified = &stale.last().expect("pushed").2;
                invs.insert(
                    manifest.id.clone(),
                    Arc::new(Self::build(dir, manifest, verified)),
                );
            } else {
                invs.insert(
                    manifest.id.clone(),
                    Arc::new(Self::build(dir, manifest, &verified)),
                );
            }
        }
        if !stale.is_empty() {
            let items: Vec<crate::index::Rebuild<'_>> = stale
                .iter()
                .map(|(key, id, verified)| crate::index::Rebuild {
                    user_key: key,
                    inv: id,
                    history: &verified.history,
                    segments: &verified.segments,
                })
                .collect();
            self.rebuilding.store(true, Ordering::SeqCst);
            let rebuilt = self.index.replace_all(&items).await;
            self.rebuilding.store(false, Ordering::SeqCst);
            rebuilt?;
        }
        for id in self.index.investigations().await? {
            if invs
                .get(&id)
                .is_none_or(|inv: &Arc<Inv>| inv.deleted.load(Ordering::SeqCst))
            {
                self.index.remove(&id).await?;
            }
        }
        *self.invs.write().unwrap_or_else(|e| e.into_inner()) = invs;
        self.root_bytes.store(total, Ordering::SeqCst);
        Ok(())
    }

    pub(crate) fn build(dir: PathBuf, manifest: Manifest, verified: &Verified) -> Inv {
        let (reported, refused) = reported(&verified.history);
        let writer = Writer {
            epoch: verified.last_epoch(),
            last_seq: verified.last_seq(),
            last_hash: verified.last_hash.clone(),
            last_kind: verified.history.last().map(|(_, event)| event.kind),
            active: None,
            next_number: verified
                .segments
                .iter()
                .map(|segment| segment.number)
                .max()
                .unwrap_or(0)
                + 1,
            bytes: verified.bytes(),
            max_epoch: verified.max_epoch,
            open_tail: verified.open_tail.clone(),
            reported,
            refused: refused.clone(),
            index_dirty: false,
            ready: false,
        };
        let integrity = Integrity {
            orphans: verified.orphans.clone(),
            torn: verified
                .torn()
                .map(|segment| segment.name.clone())
                .collect(),
            refused: refused.into_iter().collect(),
        };
        let (seq, _) = watch::channel(verified.last_seq());
        Inv {
            id: manifest.id.clone(),
            user_id: manifest.user_id.clone(),
            user_key: user_key(&manifest.user_id),
            dir,
            deleted: AtomicBool::new(manifest.deleted_at.is_some()),
            manifest,
            writer: tokio::sync::Mutex::new(writer),
            seq,
            integrity: Mutex::new(integrity),
        }
    }

    /// The start gate. Opens for writing when the volume's epoch token
    /// matches what the segments show, or, on a new volume, when `signal`
    /// is not [`RestoreSignal::Pending`]. Opening re-verifies every
    /// investigation from disk, raises the epoch on a new volume (or where
    /// a chain broke), writes the token, and appends `recovery` wherever
    /// something was restored, torn or orphaned. Call it again whenever
    /// the restore signal changes; once open it stays open.
    pub async fn open_gate(&self, signal: RestoreSignal) -> Result<Gate> {
        let _serial = self.gate_lock.lock().await;
        let _writes = self.writes.write().await;
        if self.gate().writable() {
            return Ok(self.gate());
        }
        // Not while a replay runs; the generation it leaves is the one
        // this opening knows.
        let (_replay, generation) = match crate::replay::check(&self.config.state_dir)? {
            crate::replay::Replay::Clear { guard, generation } => (guard, generation),
            crate::replay::Replay::Running => {
                let gate = Gate::ReadOnly {
                    reason: crate::replay::REASON.into(),
                };
                self.set_gate(gate.clone());
                return Ok(gate);
            }
        };
        self.reload().await?;
        let token: Option<Token> = fs::read(self.config.state_dir.join("epoch"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let mut max_seen = 0;
        for inv in self.all() {
            max_seen = max_seen.max(inv.writer.lock().await.max_epoch);
        }
        // A restored snapshot can carry the token, so outside the boot that
        // wrote it the token alone does not prove this volume wrote the
        // segments: the restore signal must agree with what it recorded.
        // A token another instance wrote (a cloned snapshot) never
        // matches: new events must not reuse its event IDs.
        let token_matches = token.as_ref().is_some_and(|token| {
            token.epoch >= 1
                && token.epoch >= max_seen
                && token.instance_id.as_deref() == Some(self.config.instance_id.as_str())
        });
        let same_boot = token.as_ref().and_then(|token| token.boot_id.as_deref())
            == Some(self.config.boot_id.as_str());
        let reclosed = self.reclosed.load(Ordering::SeqCst);
        let same_volume = token_matches
            && match &signal {
                RestoreSignal::Pending => same_boot && !reclosed,
                RestoreSignal::NotApplicable => true,
                RestoreSignal::Complete { restore_id } => {
                    token.as_ref().and_then(|token| token.restore_id.as_ref()) == Some(restore_id)
                }
                RestoreSignal::OperatorOverride { .. } => false,
            };
        if !same_volume && signal == RestoreSignal::Pending {
            let gate = Gate::ReadOnly {
                reason: "waiting for the sidecar's restore status".into(),
            };
            self.set_gate(gate.clone());
            return Ok(gate);
        }
        let volume_epoch = match &token {
            Some(token) if same_volume => token.epoch,
            _ => max_seen.max(token.as_ref().map_or(0, |token| token.epoch)) + 1,
        };
        let restore = (!same_volume).then_some(&signal);
        let mut top = volume_epoch;
        let mut recoveries = Vec::new();
        for inv in self.all() {
            if inv.deleted.load(Ordering::SeqCst) {
                continue;
            }
            let mut writer = inv.writer.lock().await;
            let integrity = inv.integrity();
            // New events must not reuse the ID of an orphaned one.
            let collides = integrity
                .orphans
                .iter()
                .any(|orphan| orphan.epoch >= writer.epoch);
            if restore.is_some() {
                writer.epoch = volume_epoch;
            } else if collides {
                writer.epoch = writer.max_epoch + 1;
            } else if writer.epoch == 0 {
                writer.epoch = volume_epoch;
            }
            top = top.max(writer.epoch);
            writer.active = match writer.open_tail.clone() {
                Some(name)
                    if segment::parse_segment_name(&name).map(|(epoch, _)| epoch)
                        == Some(writer.epoch)
                        && !writer.refused.contains(&name) =>
                {
                    let dir = inv.dir.clone();
                    let active = tokio::task::spawn_blocking(move || Active::reopen(&dir, &name))
                        .await
                        .map_err(|_| {
                            LedgerError::Io(std::io::Error::other("reopen task failed"))
                        })??;
                    (active.len < self.limits().segment_bytes).then_some(active)
                }
                _ => None,
            };
            writer.ready = true;
            let mut issues: Vec<String> = integrity
                .torn
                .iter()
                .map(|name| format!("torn:{name}"))
                .chain(integrity.orphans.iter().map(Orphan::issue))
                .filter(|issue| !writer.reported.contains(issue))
                .collect();
            issues.sort();
            if restore.is_some() || !issues.is_empty() {
                recoveries.push((inv.clone(), issues));
            }
        }
        // Every recovery is durable before the token says this volume is
        // known: a crash in between redoes the recovery on the next start.
        for (inv, issues) in recoveries {
            self.record_recovery(&inv, restore, issues).await?;
        }
        let restore_id = match &signal {
            RestoreSignal::Complete { restore_id } => Some(restore_id.clone()),
            _ if same_volume => token.as_ref().and_then(|token| token.restore_id.clone()),
            _ => None,
        };
        let state_dir = self.config.state_dir.clone();
        write_atomically(
            &state_dir,
            "epoch",
            &serde_json::to_vec(&Token {
                epoch: top,
                instance_id: Some(self.config.instance_id.clone()),
                restore_id,
                boot_id: Some(self.config.boot_id.clone()),
            })?,
        )?;
        if signal != RestoreSignal::Pending {
            self.reclosed.store(false, Ordering::SeqCst);
        }
        self.volume_epoch.store(top, Ordering::SeqCst);
        *self
            .replay_generation
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(generation);
        let gate = Gate::Writable {
            epoch: top,
            same_volume,
        };
        self.set_gate(gate.clone());
        Ok(gate)
    }

    /// The investigation, if the viewer may read it. Anything else,
    /// including another user's, is [`LedgerError::NotFound`].
    pub(crate) fn visible(&self, viewer: &Viewer, id: &str) -> Result<Arc<Inv>> {
        if !valid_id(id) {
            return Err(LedgerError::NotFound);
        }
        let inv = self
            .invs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or(LedgerError::NotFound)?;
        if inv.deleted.load(Ordering::SeqCst) || !viewer.can_read(&inv.id, &inv.user_key) {
            return Err(LedgerError::NotFound);
        }
        Ok(inv)
    }

    /// Every investigation the viewer may read, by ID.
    pub(crate) fn readable(&self, viewer: &Viewer) -> Vec<Arc<Inv>> {
        let mut invs: Vec<Arc<Inv>> = self
            .all()
            .into_iter()
            .filter(|inv| {
                !inv.deleted.load(Ordering::SeqCst) && viewer.can_read(&inv.id, &inv.user_key)
            })
            .collect();
        invs.sort_by(|a, b| a.id.cmp(&b.id));
        invs
    }

    /// Whether the index is being rebuilt (reads and writes would wait).
    pub fn rebuilding(&self) -> bool {
        self.rebuilding.load(Ordering::SeqCst)
    }

    /// VM-wide status, every user's bytes included. Internal: for Glitch's
    /// own logs and gates, never returned to a caller (see
    /// [`Ledger::status_for`]).
    pub fn internal_status(&self) -> LedgerStatus {
        LedgerStatus {
            gate: self.gate(),
            volume_epoch: self.volume_epoch.load(Ordering::SeqCst),
            bytes: self.root_bytes.load(Ordering::SeqCst),
            root_quota: self.limits().root_bytes,
            investigation_quota: self.limits().investigation_bytes,
        }
    }

    async fn view(&self, inv: &Inv) -> Result<InvestigationView> {
        let (epoch, last_seq, bytes) = {
            let writer = inv.writer.lock().await;
            (writer.epoch, writer.last_seq, writer.bytes)
        };
        let mut view = InvestigationView {
            id: inv.id.clone(),
            user_id: inv.user_id.clone(),
            instance_id: inv.manifest.instance_id.clone(),
            created_at: inv.manifest.created_at.clone(),
            title: None,
            target_description: None,
            program: None,
            epoch,
            last_seq,
            bytes,
            integrity: inv.integrity(),
        };
        for event in self
            .index
            .of_kinds(&inv.user_key, &inv.id, &[EventKind::InvestigationUpdated])
            .await?
        {
            let field = |key: &str| {
                event
                    .data
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            view.title = field("title").or(view.title);
            view.target_description = field("target_description").or(view.target_description);
            view.program = field("program").or(view.program);
        }
        Ok(view)
    }

    /// The viewer's investigations, oldest first.
    pub async fn list_investigations(&self, viewer: &Viewer) -> Result<Vec<InvestigationView>> {
        let mut views = Vec::new();
        for inv in self.readable(viewer) {
            views.push(self.view(&inv).await?);
        }
        views.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Ok(views)
    }

    pub async fn investigation(&self, viewer: &Viewer, id: &str) -> Result<InvestigationView> {
        let inv = self.visible(viewer, id)?;
        self.view(&inv).await
    }

    /// Events with `seq` greater than `after`, at most `limit` (≤ 200).
    pub async fn events_after(
        &self,
        viewer: &Viewer,
        id: &str,
        after: u64,
        limit: u32,
    ) -> Result<Vec<Event>> {
        let inv = self.visible(viewer, id)?;
        Ok(self
            .index
            .events_after(&inv.user_key, &inv.id, after, limit.clamp(1, 200))
            .await?
            .into_iter()
            .map(|event| redact(viewer, event))
            .collect())
    }

    /// Long poll: like [`Ledger::events_after`], but waits up to `wait` for
    /// the first new event when there is none yet.
    pub async fn wait_events(
        &self,
        viewer: &Viewer,
        id: &str,
        after: u64,
        limit: u32,
        wait: Duration,
    ) -> Result<Vec<Event>> {
        let inv = self.visible(viewer, id)?;
        let mut changes = inv.seq.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let events = self.events_after(viewer, id, after, limit).await?;
            if !events.is_empty() {
                return Ok(events);
            }
            // Appends are indexed before waiters are woken, so a change
            // seen from here on means there is something new to read.
            changes.borrow_and_update();
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return self.events_after(viewer, id, after, limit).await,
            }
        }
    }

    /// One event, in full (tool-call excerpts included), by ID.
    pub async fn read_event(&self, viewer: &Viewer, event_id: &str) -> Result<Event> {
        let id: EventId = event_id.parse().map_err(|()| LedgerError::NotFound)?;
        let inv = self.visible(viewer, &id.investigation)?;
        self.index
            .event(&inv.user_key, event_id)
            .await?
            .filter(|event| event.investigation() == inv.id)
            .ok_or(LedgerError::NotFound)
    }

    /// One thread in order, `limit` (≤ 200) events after `after`.
    pub async fn thread(
        &self,
        viewer: &Viewer,
        id: &str,
        thread_id: &str,
        after: u64,
        limit: u32,
    ) -> Result<Vec<Event>> {
        let inv = self.visible(viewer, id)?;
        let root = self
            .index
            .event(&inv.user_key, thread_id)
            .await?
            .filter(|event| event.investigation() == inv.id && event.thread_id == event.id)
            .ok_or(LedgerError::NotFound)?;
        Ok(self
            .index
            .thread(&inv.user_key, &inv.id, &root.id, after, limit.clamp(1, 200))
            .await?
            .into_iter()
            .map(|event| redact(viewer, event))
            .collect())
    }

    /// Findings with their status in force and open proposals.
    pub async fn findings(&self, viewer: &Viewer, id: &str) -> Result<Vec<FindingView>> {
        let inv = self.visible(viewer, id)?;
        let events = self
            .index
            .of_kinds(
                &inv.user_key,
                &inv.id,
                &[
                    EventKind::FindingCreated,
                    EventKind::FindingEvidence,
                    EventKind::FindingStatusProposed,
                    EventKind::FindingStatus,
                    EventKind::Review,
                ],
            )
            .await?;
        Ok(fold(&events))
    }

    fn target_view(row: TargetRow, links: &[LinkRow]) -> TargetView {
        let mine = |link: &&LinkRow| {
            link.from_target == row.id || link.to_target.as_deref() == Some(&row.id)
        };
        TargetView {
            aliases: links
                .iter()
                .filter(|link| link.link == "alias")
                .filter(mine)
                .cloned()
                .collect(),
            relations: links
                .iter()
                .filter(|link| link.link == "relation")
                .filter(mine)
                .cloned()
                .collect(),
            id: row.id,
            investigation: row.investigation,
            key: row.key,
            display: row.display,
        }
    }

    pub async fn targets(&self, viewer: &Viewer, id: &str) -> Result<Vec<TargetView>> {
        let inv = self.visible(viewer, id)?;
        let links = self.index.links(&inv.user_key, &inv.id).await?;
        Ok(self
            .index
            .targets(&inv.user_key, &inv.id)
            .await?
            .into_iter()
            .map(|row| Self::target_view(row, &links))
            .collect())
    }

    pub async fn target(&self, viewer: &Viewer, id: &str, target_id: &str) -> Result<TargetView> {
        let inv = self.visible(viewer, id)?;
        let row = self
            .index
            .target(&inv.user_key, &inv.id, target_id)
            .await?
            .ok_or(LedgerError::NotFound)?;
        let links = self.index.links(&inv.user_key, &inv.id).await?;
        Ok(Self::target_view(row, &links))
    }

    /// The investigations a run capability may read: its home plus those
    /// the operator granted it with `read_granted` events in the home
    /// investigation for that run. Grants never cross users.
    pub async fn read_set(
        &self,
        viewer: &Viewer,
        home: &str,
        run_id: &str,
    ) -> Result<BTreeSet<String>> {
        let inv = self.visible(viewer, home)?;
        let mut set = BTreeSet::from([inv.id.clone()]);
        for event in self
            .index
            .of_kinds(&inv.user_key, &inv.id, &[EventKind::ReadGranted])
            .await?
        {
            if event.data.get("run_id").and_then(Value::as_str) != Some(run_id) {
                continue;
            }
            for other in event
                .data
                .get("investigations")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let owned = self
                    .invs
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(other)
                    .is_some_and(|other| {
                        other.user_key == inv.user_key && !other.deleted.load(Ordering::SeqCst)
                    });
                if owned {
                    set.insert(other.to_owned());
                }
            }
        }
        Ok(set)
    }

    /// What one user may see of the ledger's status: the gate, their own
    /// investigations and bytes, and whether the VM-wide quota is nearly
    /// full, never other users' counts.
    pub async fn status_for(&self, viewer: &Viewer) -> UserStatus {
        let mut investigations = 0;
        let mut bytes = 0;
        for inv in self.readable(viewer) {
            investigations += 1;
            bytes += inv.writer.lock().await.bytes;
        }
        let limits = self.limits();
        let root = self.root_bytes.load(Ordering::SeqCst);
        UserStatus {
            gate: self.gate(),
            investigations,
            bytes,
            investigation_quota: limits.investigation_bytes,
            ledger_nearly_full: root.saturating_mul(10) >= limits.root_bytes.saturating_mul(9),
            ledger_full: root >= limits.root_bytes,
        }
    }

    /// Investigations marked deleted whose segments are still on disk,
    /// across users. Internal: for the purge loop, never returned to a
    /// caller. The caller purges each once the manifest's receipt arrived.
    pub fn internal_pending_purges(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .all()
            .into_iter()
            .filter(|inv| inv.deleted.load(Ordering::SeqCst))
            .filter(|inv| segment::list_segments(&inv.dir).is_ok_and(|s| !s.is_empty()))
            .map(|inv| inv.id.clone())
            .collect();
        ids.sort();
        ids
    }
}
