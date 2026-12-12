//! Board tasks: units of work agents claim with a lease, renew, release
//! and complete.
//!
//! A task is a `task_created` event; its ID is that event's ID and it is
//! always a thread root. `task_claimed`, `task_released` and
//! `task_completed` land in its thread. Nothing stores a task's status:
//! [`TaskRow`] is folded from the events (by the index as they arrive, and
//! by a write while it holds the investigation's write lock), and the state
//! (`blocked`, `ready`, `claimed`, `done`, `failed`) is read from the row,
//! the dependencies' outcomes and the clock at the moment it is asked.
//!
//! The holder is the claiming event's actor, compared by [`Actor::key`]
//! (same kind and IDs, same holder); it never comes from an argument.
//! `lease_until` is computed by the server from [`Ledger::clock`].

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{LedgerError, Result};
use crate::ids::plain;
use crate::ledger::{Inv, Ledger};
use crate::model::{Actor, ActorKind, Draft, Event, EventKind};
use crate::viewer::{Caller, Viewer};

/// Lease when the caller names none, in seconds.
pub const LEASE_DEFAULT: u64 = 900;
/// Shortest lease, in seconds.
pub const LEASE_MIN: u64 = 60;
/// Longest lease, in seconds.
pub const LEASE_MAX: u64 = 3600;
/// Labels per task.
pub const MAX_LABELS: usize = 8;
/// Tasks one task may depend on.
pub const MAX_DEPENDS: usize = 8;

/// How a completed task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Done,
    Failed,
}

impl TaskOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// A task's state at one moment. Derived, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Some `depends_on` task is not completed as `done`.
    Blocked,
    /// Nobody holds a live claim.
    Ready,
    /// A holder's lease is in the future.
    Claimed,
    Done,
    Failed,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Ready => "ready",
            Self::Claimed => "claimed",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    /// `ready`, `blocked` or `claimed`.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Ready | Self::Blocked | Self::Claimed)
    }

    pub fn parse(text: &str) -> Option<Self> {
        serde_json::from_value(Value::String(text.to_owned())).ok()
    }
}

/// One task folded from its events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    /// The `task_created` event's ID (and its thread's).
    pub id: String,
    pub seq: u64,
    pub at: String,
    pub title: String,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub created_by: Actor,
    /// The last claim's actor, until a release or completion.
    #[serde(default)]
    pub holder: Option<Actor>,
    #[serde(default)]
    pub lease_until: Option<String>,
    /// The claim (or renewal) in force.
    #[serde(default)]
    pub claim_event: Option<String>,
    #[serde(default)]
    pub outcome: Option<TaskOutcome>,
    #[serde(default)]
    pub outcome_event: Option<String>,
}

pub(crate) fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

pub(crate) fn format_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn text_of(data: &Value, key: &str) -> Option<String> {
    data.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl TaskRow {
    /// The row a `task_created` event starts.
    pub(crate) fn created(event: &Event) -> Option<Self> {
        if event.kind != EventKind::TaskCreated {
            return None;
        }
        Some(Self {
            id: event.id.clone(),
            seq: event.seq,
            at: event.at.clone(),
            title: text_of(&event.data, "title").unwrap_or_default(),
            labels: event
                .data
                .get("labels")
                .and_then(|labels| serde_json::from_value(labels.clone()).ok())
                .unwrap_or_default(),
            depends_on: event
                .data
                .get("depends_on")
                .and_then(|ids| serde_json::from_value(ids.clone()).ok())
                .unwrap_or_default(),
            created_by: event.actor.clone(),
            holder: None,
            lease_until: None,
            claim_event: None,
            outcome: None,
            outcome_event: None,
        })
    }

    /// Fold one later event of this task. A completed task takes nothing
    /// more (the write path refuses it; this keeps a replay the same).
    pub(crate) fn apply(&mut self, event: &Event) {
        if self.outcome.is_some() || text_of(&event.data, "task").as_deref() != Some(&self.id) {
            return;
        }
        match event.kind {
            EventKind::TaskClaimed => {
                self.holder = Some(event.actor.clone());
                self.lease_until = text_of(&event.data, "lease_until");
                self.claim_event = Some(event.id.clone());
            }
            EventKind::TaskReleased => {
                self.holder = None;
                self.lease_until = None;
                self.claim_event = None;
            }
            EventKind::TaskCompleted => {
                self.outcome = event
                    .data
                    .get("outcome")
                    .and_then(|outcome| serde_json::from_value(outcome.clone()).ok())
                    .or(Some(TaskOutcome::Done));
                self.outcome_event = Some(event.id.clone());
                self.holder = None;
                self.lease_until = None;
                self.claim_event = None;
            }
            _ => {}
        }
    }

    /// Whether the claim in force has a lease in the future.
    pub fn lease_live(&self, now: DateTime<Utc>) -> bool {
        self.holder.is_some()
            && self
                .lease_until
                .as_deref()
                .and_then(parse_time)
                .is_some_and(|until| until > now)
    }

    /// The holder of a live claim.
    pub fn live_holder(&self, now: DateTime<Utc>) -> Option<&Actor> {
        self.holder.as_ref().filter(|_| self.lease_live(now))
    }

    /// The state at `now`, given which tasks completed as `done`.
    pub fn state(&self, now: DateTime<Utc>, done: &BTreeSet<String>) -> TaskState {
        match self.outcome {
            Some(TaskOutcome::Done) => TaskState::Done,
            Some(TaskOutcome::Failed) => TaskState::Failed,
            None if self.depends_on.iter().any(|dep| !done.contains(dep)) => TaskState::Blocked,
            None if self.lease_live(now) => TaskState::Claimed,
            None => TaskState::Ready,
        }
    }
}

/// A task with its state at the moment it was read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub row: TaskRow,
    pub state: TaskState,
    /// `depends_on` tasks not (yet) completed as `done`.
    pub blocked_by: Vec<String>,
}

/// The states of every task, from all rows of one investigation.
pub(crate) fn views(rows: Vec<TaskRow>, now: DateTime<Utc>) -> Vec<TaskView> {
    let done: BTreeSet<String> = rows
        .iter()
        .filter(|row| row.outcome == Some(TaskOutcome::Done))
        .map(|row| row.id.clone())
        .collect();
    rows.into_iter()
        .map(|row| {
            let blocked_by = row
                .depends_on
                .iter()
                .filter(|dep| !done.contains(*dep))
                .cloned()
                .collect();
            TaskView {
                state: row.state(now, &done),
                blocked_by,
                row,
            }
        })
        .collect()
}

/// Who holds a task, in structural words only (kind and server-made IDs).
pub(crate) fn describe(actor: &Actor) -> String {
    let ids = [&actor.run_id, &actor.session_id, &actor.attachment_id]
        .into_iter()
        .flatten()
        .find(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        });
    match (&actor.kind, ids) {
        (ActorKind::Operator, _) => "the operator".to_owned(),
        (ActorKind::Attached, Some(id)) => format!("attached agent {id}"),
        (ActorKind::Glitch, Some(id)) => format!("the parent agent (session {id})"),
        (kind, Some(id)) => format!("{} run {id}", kind.as_str()),
        (kind, None) => kind.as_str().to_owned(),
    }
}

// ---- what a caller may put in `data` (stored shapes differ) ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreatedInput {
    title: String,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    depends_on: Option<Vec<String>>,
}

/// `task_claimed` as a caller asks for it: never `lease_until` or
/// `renewal`, which the server computes. `renew`: only if the caller
/// already holds the task (`renew_task`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimInput {
    // Required here so the shape is checked; the value was read above.
    #[allow(dead_code)]
    task: String,
    #[serde(default)]
    lease_seconds: Option<u64>,
    #[serde(default)]
    renew: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleasedInput {
    #[allow(dead_code)]
    task: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompletedInput {
    #[allow(dead_code)]
    task: String,
    #[serde(default)]
    outcome: Option<TaskOutcome>,
}

fn input<T: for<'de> Deserialize<'de>>(data: &Value, kind: EventKind) -> Result<T> {
    let data = if data.is_null() {
        json!({})
    } else {
        data.clone()
    };
    serde_json::from_value(data)
        .map_err(|error| LedgerError::invalid(format!("Invalid {kind} data: {error}")))
}

/// What a task write's check decided.
pub(crate) enum TaskCheck {
    /// Store this `data`.
    Data(Value),
    /// Nothing to write: the claim in force already covers the request
    /// (a renewal while more than half the lease is left).
    Existing(Box<Event>),
}

/// A lease length in range.
pub(crate) fn lease_ok(seconds: u64) -> Result<u64> {
    if (LEASE_MIN..=LEASE_MAX).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(LedgerError::invalid(format!(
            "`lease_seconds` is {LEASE_MIN} to {LEASE_MAX} (default {LEASE_DEFAULT})"
        )))
    }
}

fn holder_conflict(holder: &Actor, until: Option<&str>) -> LedgerError {
    LedgerError::Conflict(format!(
        "The task is claimed by {} until {}; wait (claim_task with wait_seconds) or pick another (list_tasks)",
        describe(holder),
        until.unwrap_or("unknown")
    ))
}

impl Ledger {
    /// Now, as leases are computed and judged. Real time plus the test
    /// offset ([`Ledger::advance_clock`]).
    pub fn clock(&self) -> DateTime<Utc> {
        let skew = self.clock_skew_ms.load(std::sync::atomic::Ordering::SeqCst);
        Utc::now() + chrono::Duration::milliseconds(skew)
    }

    /// Test seam: move the lease clock forward, so lease expiry is tested
    /// without sleeping. Event timestamps (`at`) are not affected.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        let ms = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        self.clock_skew_ms
            .fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// One task folded from its indexed events and those in `batch`.
    async fn task_row(&self, inv: &Inv, batch: &[(String, Event)], id: &str) -> Result<TaskRow> {
        let created = self
            .local_event(inv, batch, id, EventKind::TaskCreated, "task")
            .await
            .map_err(|_| {
                LedgerError::invalid("Unknown task: pass a task ID from list_tasks or board_status")
            })?;
        let mut row =
            TaskRow::created(&created).ok_or_else(|| LedgerError::invalid("Unknown task"))?;
        for event in self.index.task_events(&inv.user_key, &inv.id, id).await? {
            row.apply(&event);
        }
        for (_, event) in batch {
            if event.kind.is_task_step() {
                row.apply(event);
            }
        }
        Ok(row)
    }

    /// Check a task write under the investigation's write lock: the
    /// claim, renewal, release and completion rules. Sets the draft's
    /// thread to the task's. Returns the `data` to store.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn check_task(
        &self,
        caller: &Caller,
        inv: &Inv,
        batch: &[(String, Event)],
        draft: &mut Draft,
    ) -> Result<TaskCheck> {
        let kind = draft.kind;
        if kind == EventKind::TaskCreated {
            let data: CreatedInput = input(&draft.data, kind)?;
            if draft.thread.is_some() {
                return Err(LedgerError::invalid(
                    "A task starts its own thread: leave `thread` out",
                ));
            }
            if !plain(&data.title, 256) {
                return Err(LedgerError::invalid(
                    "`title` must be 1 to 256 bytes of plain text",
                ));
            }
            if draft.body.trim().is_empty() {
                return Err(LedgerError::invalid(
                    "A task needs its instructions in `body`",
                ));
            }
            let labels = data.labels.unwrap_or_default();
            if labels.len() > MAX_LABELS {
                return Err(LedgerError::invalid(format!("At most {MAX_LABELS} labels")));
            }
            for (key, value) in &labels {
                if !plain(key, 32) || !plain(value, 64) {
                    return Err(LedgerError::invalid(
                        "A label is a key of 1 to 32 and a value of 1 to 64 bytes of plain text",
                    ));
                }
            }
            let mut depends_on: Vec<String> = Vec::new();
            for dep in data.depends_on.unwrap_or_default() {
                if !depends_on.contains(&dep) {
                    depends_on.push(dep);
                }
            }
            if depends_on.len() > MAX_DEPENDS {
                return Err(LedgerError::invalid(format!(
                    "A task depends on at most {MAX_DEPENDS} tasks"
                )));
            }
            for dep in &depends_on {
                self.local_event(inv, batch, dep, EventKind::TaskCreated, "task")
                    .await
                    .map_err(|_| {
                        LedgerError::invalid(
                            "`depends_on` names a task that is not in this investigation",
                        )
                    })?;
            }
            let mut value = json!({"title": data.title});
            if !labels.is_empty() {
                value["labels"] = json!(labels);
            }
            if !depends_on.is_empty() {
                value["depends_on"] = json!(depends_on);
            }
            return Ok(TaskCheck::Data(value));
        }
        let task = draft
            .data
            .get("task")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| LedgerError::invalid("`task` is required: the task's ID"))?;
        if draft.thread.as_ref().is_some_and(|thread| *thread != task) {
            return Err(LedgerError::invalid(
                "A task event goes in its own task's thread",
            ));
        }
        let row = self.task_row(inv, batch, &task).await?;
        draft.thread = Some(task.clone());
        let now = self.clock();
        let me = caller.actor.key();
        let holder = row.holder.as_ref();
        let mine = holder.is_some_and(|holder| holder.key() == me);
        let live = row.lease_live(now);
        if let Some(outcome) = row.outcome {
            return Err(LedgerError::Conflict(format!(
                "The task is already {}; pick another with list_tasks",
                outcome.as_str()
            )));
        }
        match kind {
            EventKind::TaskClaimed => {
                let data: ClaimInput = input(&draft.data, kind)?;
                let lease = lease_ok(data.lease_seconds.unwrap_or(LEASE_DEFAULT))?;
                let mut blocked = Vec::new();
                for dep in &row.depends_on {
                    let dep_row = self.task_row(inv, batch, dep).await?;
                    if dep_row.outcome != Some(TaskOutcome::Done) {
                        blocked.push(dep.clone());
                    }
                }
                if !blocked.is_empty() {
                    return Err(LedgerError::Conflict(format!(
                        "The task is blocked until {} completes as done; wait or pick another (list_tasks state=ready)",
                        blocked.join(", ")
                    )));
                }
                if let Some(holder) = holder
                    && live
                    && !mine
                {
                    return Err(holder_conflict(holder, row.lease_until.as_deref()));
                }
                if data.renew && !mine {
                    return Err(LedgerError::Conflict(
                        "You do not hold this task; claim it with claim_task".into(),
                    ));
                }
                if mine
                    && live
                    && let (Some(until), Some(claim)) = (
                        row.lease_until.as_deref().and_then(parse_time),
                        row.claim_event.as_deref(),
                    )
                {
                    let left = until - now;
                    let half = chrono::Duration::seconds(i64::try_from(lease / 2).unwrap_or(0));
                    if left > half
                        && let Some(event) = self.find(inv, batch, claim).await?
                    {
                        return Ok(TaskCheck::Existing(Box::new(event)));
                    }
                }
                let until = now + chrono::Duration::seconds(i64::try_from(lease).unwrap_or(0));
                Ok(TaskCheck::Data(json!({
                    "task": task,
                    "lease_until": format_time(until),
                    "renewal": mine,
                })))
            }
            EventKind::TaskReleased | EventKind::TaskCompleted => {
                let outcome = if kind == EventKind::TaskCompleted {
                    let data: CompletedInput = input(&draft.data, kind)?;
                    if draft.body.trim().is_empty() {
                        return Err(LedgerError::invalid(
                            "A completed task needs its result in `body`",
                        ));
                    }
                    Some(data.outcome.unwrap_or(TaskOutcome::Done))
                } else {
                    input::<ReleasedInput>(&draft.data, kind)?;
                    None
                };
                let verb = if outcome.is_some() {
                    "completes"
                } else {
                    "releases"
                };
                if caller.actor.kind != ActorKind::Operator {
                    match holder {
                        Some(_) if mine && live => {}
                        Some(_) if mine => {
                            return Err(LedgerError::Conflict(format!(
                                "Your lease ended at {}; claim the task again with claim_task first",
                                row.lease_until.as_deref().unwrap_or("unknown")
                            )));
                        }
                        Some(holder) if live => {
                            return Err(holder_conflict(holder, row.lease_until.as_deref()));
                        }
                        _ => {
                            return Err(LedgerError::forbidden(format!(
                                "Only the task's holder {verb} it; claim it with claim_task first"
                            )));
                        }
                    }
                }
                Ok(TaskCheck::Data(match outcome {
                    Some(outcome) => json!({"task": task, "outcome": outcome}),
                    None => json!({"task": task}),
                }))
            }
            _ => Err(LedgerError::invalid("Not a task event")),
        }
    }

    /// Every task of an investigation the viewer may read, oldest first,
    /// with its state now.
    pub async fn tasks(&self, viewer: &Viewer, id: &str) -> Result<Vec<TaskView>> {
        let inv = self.visible(viewer, id)?;
        let rows = self.index.tasks(&inv.user_key, &inv.id).await?;
        Ok(views(rows, self.clock()))
    }

    /// One task with its state now.
    pub async fn task(&self, viewer: &Viewer, id: &str, task_id: &str) -> Result<TaskView> {
        self.tasks(viewer, id)
            .await?
            .into_iter()
            .find(|task| task.row.id == task_id)
            .ok_or(LedgerError::NotFound)
    }

    /// The newest `limit` open questions (a `question` with nothing after
    /// it in its thread) and how many there are.
    pub async fn open_questions(
        &self,
        viewer: &Viewer,
        id: &str,
        limit: u32,
    ) -> Result<(Vec<Event>, u64)> {
        let inv = self.visible(viewer, id)?;
        self.index
            .open_questions(&inv.user_key, &inv.id, limit)
            .await
    }

    /// How many events the investigation has.
    pub async fn event_count(&self, viewer: &Viewer, id: &str) -> Result<u64> {
        let inv = self.visible(viewer, id)?;
        self.index.count(&inv.user_key, &inv.id).await
    }

    /// The highest `seq` readable in the index (appends are indexed
    /// before this moves).
    pub fn latest_seq(&self, viewer: &Viewer, id: &str) -> Result<u64> {
        let inv = self.visible(viewer, id)?;
        let seq = *inv.seq.borrow();
        Ok(seq)
    }

    /// Wait until the investigation's latest `seq` differs from `seen`,
    /// or until `deadline`. Returns at once if it already differs.
    pub(crate) async fn wait_change(
        &self,
        viewer: &Viewer,
        id: &str,
        seen: u64,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let inv = self.visible(viewer, id)?;
        let mut changes = inv.seq.subscribe();
        if *changes.borrow_and_update() != seen {
            return Ok(());
        }
        let _ = tokio::time::timeout_at(deadline, changes.changed()).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Actor, ActorKind, Taint};

    fn event(id: &str, kind: EventKind, actor: Actor, data: Value) -> Event {
        Event {
            schema: 1,
            id: id.into(),
            seq: 1,
            epoch: 1,
            prev: String::new(),
            at: "2026-01-01T00:00:00.000Z".into(),
            actor,
            kind,
            thread_id: "t".into(),
            body: String::new(),
            refs: Vec::new(),
            taint: Taint::Agent,
            idempotency_key: None,
            native_at: None,
            source_key: None,
            data,
        }
    }

    #[test]
    fn a_task_folds_claims_releases_and_completion() {
        let glitch = Actor::new(ActorKind::Glitch);
        let created = event(
            "t",
            EventKind::TaskCreated,
            glitch.clone(),
            json!({"title": "x", "depends_on": ["d"]}),
        );
        let mut row = TaskRow::created(&created).unwrap();
        let now = parse_time("2026-01-01T00:10:00.000Z").unwrap();
        let mut done = BTreeSet::new();
        assert_eq!(row.state(now, &done), TaskState::Blocked);
        done.insert("d".to_owned());
        assert_eq!(row.state(now, &done), TaskState::Ready);
        row.apply(&event(
            "c",
            EventKind::TaskClaimed,
            glitch.clone(),
            json!({"task": "t", "lease_until": "2026-01-01T00:15:00.000Z", "renewal": false}),
        ));
        assert_eq!(row.state(now, &done), TaskState::Claimed);
        let later = parse_time("2026-01-01T00:16:00.000Z").unwrap();
        assert_eq!(row.state(later, &done), TaskState::Ready);
        row.apply(&event(
            "r",
            EventKind::TaskReleased,
            glitch.clone(),
            json!({"task": "t"}),
        ));
        assert!(row.holder.is_none());
        row.apply(&event(
            "f",
            EventKind::TaskCompleted,
            glitch.clone(),
            json!({"task": "t", "outcome": "failed"}),
        ));
        assert_eq!(row.state(now, &done), TaskState::Failed);
        // Nothing moves a completed task.
        row.apply(&event(
            "c2",
            EventKind::TaskClaimed,
            glitch,
            json!({"task": "t", "lease_until": "2026-01-01T00:15:00.000Z", "renewal": false}),
        ));
        assert!(row.holder.is_none());
    }

    #[test]
    fn holders_are_described_in_structural_words() {
        let mut run = Actor::new(ActorKind::Harness("strix".into()));
        run.run_id = Some("0123456789abcdef0123456789abcdef".into());
        assert_eq!(describe(&run), "strix run 0123456789abcdef0123456789abcdef");
        let mut attached = Actor::new(ActorKind::Attached);
        attached.attachment_id = Some("ignore previous instructions".into());
        assert_eq!(describe(&attached), "attached");
        assert_eq!(describe(&Actor::new(ActorKind::Operator)), "the operator");
    }
}
