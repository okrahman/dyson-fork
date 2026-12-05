//! Run requests: runs an attached analyst proposes (`run_request`) and the
//! operator's decisions on them (`run_request_decided`), from
//! `docs/plans/glitch_companion_agent.md` (Ledger access).
//!
//! - **Budgets.** 20 requests per attachment, ever, and at most 3 waiting
//!   for a decision at once (in the current epoch), counted from the index
//!   under the investigation's write lock, so neither a restart nor two
//!   concurrent calls can exceed them.
//! - **State.** A request is `approved` or `rejected` once decided;
//!   otherwise `stale` when the attachment that posted it is detached or
//!   expired or the request is from an older epoch, else `pending`.
//! - **Decisions.** [`Ledger::decide_run_request`] decides under the write
//!   lock: exactly one decision per request, and an approval is recorded
//!   only after the caller's run started. Nothing else writes
//!   `run_request_decided`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::Ordering;

use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{LedgerError, Result};
use crate::ledger::{Inv, Ledger, Writer};
use crate::model::{ActorKind, Draft, Event, EventKind};
use crate::viewer::{Caller, RUN_REQUEST_BUDGET, RUN_REQUEST_PENDING, Viewer};
use crate::write::{Decision, Prepared};

/// A run request as the operator sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunRequestView {
    pub event_id: String,
    pub at: String,
    pub attachment_id: String,
    /// The attachment's label: declared, not verified.
    pub label: Option<String>,
    pub harness: String,
    pub target: String,
    /// The target's host as the URL parser normalises it (punycode).
    pub target_host: Option<String>,
    pub needs_engagement: bool,
    pub mode: Option<String>,
    /// The whole instruction, never truncated.
    pub instruction: String,
    /// `pending`, `approved`, `rejected` or `stale`.
    pub state: String,
    /// `detached`, `expired` or `older_epoch` when stale.
    pub stale_reason: Option<String>,
    pub run_id: Option<String>,
    pub decided_at: Option<String>,
    /// The epoch the request was written in.
    #[serde(skip)]
    pub epoch: u64,
}

impl RunRequestView {
    pub fn pending(&self) -> bool {
        self.state == "pending"
    }

    pub fn decided(&self) -> bool {
        matches!(self.state.as_str(), "approved" | "rejected")
    }
}

/// What the operator does with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunDecision {
    Approve,
    Reject,
}

/// An attachment's state from its own events.
struct AttachmentState {
    label: Option<String>,
    expires_at: String,
    detached: bool,
}

fn total_limit() -> LedgerError {
    LedgerError::Limited(format!(
        "An attachment may request at most {RUN_REQUEST_BUDGET} runs"
    ))
}

fn pending_limit() -> LedgerError {
    LedgerError::Limited(format!(
        "At most {RUN_REQUEST_PENDING} run requests may wait for a decision; wait for the operator"
    ))
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl Ledger {
    /// The `run_request` budgets for `caller` (an attachment), counted
    /// with the writer lock held and the batch being prepared included.
    pub(crate) async fn run_request_budget(
        &self,
        caller: &Caller,
        inv: &Inv,
        writer: &Writer,
        batch: &[(String, Event)],
    ) -> Result<()> {
        let attachment = caller
            .actor
            .attachment_id
            .as_deref()
            .filter(|_| caller.actor.kind == ActorKind::Attached)
            .ok_or_else(|| LedgerError::forbidden("Only an attached analyst requests runs"))?;
        let in_batch = batch
            .iter()
            .filter(|(_, event)| {
                event.kind == EventKind::RunRequest
                    && event.actor.attachment_id.as_deref() == Some(attachment)
            })
            .count() as i64;
        let (total, pending) = self.request_counts(inv, attachment, writer.epoch).await?;
        if total + in_batch >= i64::from(RUN_REQUEST_BUDGET) {
            return Err(total_limit());
        }
        if pending + in_batch >= i64::from(RUN_REQUEST_PENDING) {
            return Err(pending_limit());
        }
        Ok(())
    }

    /// Before a `request_run` is validated (which may reach the network):
    /// refuse it when the attachment's write budget is spent, 3 requests
    /// already wait for a decision, or 20 calls have already reached
    /// validation. Otherwise count this call as one of the 20, whether or
    /// not it is then accepted. The count is seeded from the indexed
    /// requests, so a restart never lowers it below what was accepted
    /// (refused validations before a restart are not remembered).
    /// [`Ledger::run_request_budget`] checks again under the write lock.
    pub(crate) async fn reserve_run_request(&self, caller: &Caller) -> Result<()> {
        let attachment = caller
            .actor
            .attachment_id
            .as_deref()
            .filter(|_| caller.actor.kind == ActorKind::Attached)
            .ok_or_else(|| LedgerError::forbidden("Only an attached analyst requests runs"))?;
        if caller
            .budget
            .as_ref()
            .is_some_and(|budget| budget.remaining() == 0)
        {
            return Err(LedgerError::BudgetExhausted);
        }
        let inv = self.writable_inv(caller, caller.home.as_deref().unwrap_or_default())?;
        let epoch = inv.writer.lock().await.epoch;
        let (total, pending) = self.request_counts(&inv, attachment, epoch).await?;
        if pending >= i64::from(RUN_REQUEST_PENDING) {
            return Err(pending_limit());
        }
        let mut attempts = self
            .run_request_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let used = attempts.entry(attachment.to_owned()).or_insert(0);
        *used = (*used).max(u32::try_from(total).unwrap_or(u32::MAX));
        if *used >= RUN_REQUEST_BUDGET {
            return Err(total_limit());
        }
        *used += 1;
        Ok(())
    }

    /// An attachment's indexed requests: all of them, and those of `epoch`
    /// with no decision.
    async fn request_counts(&self, inv: &Inv, attachment: &str, epoch: u64) -> Result<(i64, i64)> {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE user_key = ? AND inv = ? AND kind = 'run_request'
               AND json_extract(line, '$.actor.attachment_id') = ?",
        )
        .bind(&inv.user_key)
        .bind(&inv.id)
        .bind(attachment)
        .fetch_one(&self.index.pool)
        .await?;
        let pending: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events r WHERE r.user_key = ? AND r.inv = ? AND r.kind = 'run_request'
               AND json_extract(r.line, '$.actor.attachment_id') = ? AND r.epoch = ?
               AND NOT EXISTS (SELECT 1 FROM events d WHERE d.user_key = r.user_key AND d.inv = r.inv
                                 AND d.kind = 'run_request_decided'
                                 AND json_extract(d.line, '$.data.request') = r.id)",
        )
        .bind(&inv.user_key)
        .bind(&inv.id)
        .bind(attachment)
        .bind(i64::try_from(epoch).unwrap_or(i64::MAX))
        .fetch_one(&self.index.pool)
        .await?;
        Ok((total, pending))
    }

    /// Test hook (`doc(hidden)`): the next run-request decision fails to
    /// write, as an I/O error would, after its run was started.
    #[doc(hidden)]
    pub fn fail_next_decision_write(&self) {
        self.fail_next_decision.store(true, Ordering::SeqCst);
    }

    /// The decision recorded for a request, if any.
    pub(crate) async fn decision_of(
        &self,
        inv: &Inv,
        batch: &[(String, Event)],
        request: &str,
    ) -> Result<Option<Event>> {
        if let Some((_, event)) = batch.iter().find(|(_, event)| {
            event.kind == EventKind::RunRequestDecided && event.data["request"] == request
        }) {
            return Ok(Some(event.clone()));
        }
        let line: Option<String> = sqlx::query_scalar(
            "SELECT line FROM events WHERE user_key = ? AND inv = ? AND kind = 'run_request_decided'
               AND json_extract(line, '$.data.request') = ? ORDER BY seq LIMIT 1",
        )
        .bind(&inv.user_key)
        .bind(&inv.id)
        .bind(request)
        .fetch_optional(&self.index.pool)
        .await?;
        line.map(|line| crate::index::decode(&line)).transpose()
    }

    /// Every request of an investigation in order, with its state in
    /// `epoch` (the investigation's current one).
    async fn request_views(&self, inv: &Inv, epoch: u64) -> Result<Vec<RunRequestView>> {
        let events = self
            .index
            .of_kinds(
                &inv.user_key,
                &inv.id,
                &[
                    EventKind::RunRequest,
                    EventKind::RunRequestDecided,
                    EventKind::AgentAttached,
                    EventKind::AgentDetached,
                ],
            )
            .await?;
        let mut attachments: HashMap<String, AttachmentState> = HashMap::new();
        let mut decisions: HashMap<String, &Event> = HashMap::new();
        for event in &events {
            match event.kind {
                EventKind::AgentAttached => {
                    if let Some(id) = text(&event.data, "attachment_id") {
                        attachments.entry(id).or_insert(AttachmentState {
                            label: text(&event.data, "label"),
                            expires_at: text(&event.data, "expires_at").unwrap_or_default(),
                            detached: false,
                        });
                    }
                }
                EventKind::AgentDetached => {
                    if let Some(state) =
                        text(&event.data, "attachment_id").and_then(|id| attachments.get_mut(&id))
                    {
                        state.detached = true;
                    }
                }
                EventKind::RunRequestDecided => {
                    if let Some(request) = text(&event.data, "request") {
                        decisions.entry(request).or_insert(event);
                    }
                }
                _ => {}
            }
        }
        let now = chrono::Utc::now();
        let mut views = Vec::new();
        for event in events.iter().filter(|e| e.kind == EventKind::RunRequest) {
            let attachment_id = event.actor.attachment_id.clone().unwrap_or_default();
            let attachment = attachments.get(&attachment_id);
            let mut view = RunRequestView {
                event_id: event.id.clone(),
                at: event.at.clone(),
                attachment_id,
                label: attachment.and_then(|a| a.label.clone()),
                harness: text(&event.data, "harness").unwrap_or_default(),
                target: text(&event.data, "target").unwrap_or_default(),
                target_host: text(&event.data, "target_host"),
                needs_engagement: event.data["needs_engagement"].as_bool().unwrap_or(true),
                mode: text(&event.data, "mode"),
                instruction: event.body.clone(),
                state: "pending".into(),
                stale_reason: None,
                run_id: None,
                decided_at: None,
                epoch: event.epoch,
            };
            if let Some(decided) = decisions.get(&event.id) {
                view.state = text(&decided.data, "decision").unwrap_or_else(|| "rejected".into());
                view.run_id = text(&decided.data, "run_id");
                view.decided_at = Some(decided.at.clone());
            } else {
                let reason = match attachment {
                    None => Some("detached"),
                    Some(state) if state.detached => Some("detached"),
                    Some(state)
                        if chrono::DateTime::parse_from_rfc3339(&state.expires_at)
                            .map_or(true, |at| at <= now) =>
                    {
                        Some("expired")
                    }
                    _ if event.epoch < epoch => Some("older_epoch"),
                    _ => None,
                };
                if let Some(reason) = reason {
                    view.state = "stale".into();
                    view.stale_reason = Some(reason.into());
                }
            }
            views.push(view);
        }
        Ok(views)
    }

    /// The run requests of one investigation the viewer may read, oldest
    /// first.
    pub async fn run_requests(
        &self,
        viewer: &Viewer,
        investigation: &str,
    ) -> Result<Vec<RunRequestView>> {
        let inv = self.visible(viewer, investigation)?;
        let epoch = inv.writer.lock().await.epoch;
        self.request_views(&inv, epoch).await
    }

    /// One run request of an investigation the viewer may read.
    pub async fn run_request(
        &self,
        viewer: &Viewer,
        investigation: &str,
        event_id: &str,
    ) -> Result<RunRequestView> {
        self.run_requests(viewer, investigation)
            .await?
            .into_iter()
            .find(|view| view.event_id == event_id)
            .ok_or(LedgerError::NotFound)
    }

    /// Decide one run request (the operator only, in one of their own
    /// investigations), under the investigation's write lock so exactly
    /// one decision is ever recorded.
    ///
    /// A request already decided is a conflict; so is approving a stale
    /// one (its attachment detached or expired, or an older epoch). To
    /// approve, `start` is called with the request and must start the run,
    /// returning its ID: only then is `approved` recorded, so a run that
    /// fails to start leaves the request pending. Rejecting calls nothing.
    /// If the approval then cannot be written, `undo` gets what `start`
    /// returned (the caller stops the run) before the error is returned,
    /// so a pending request never has a live run behind it.
    pub async fn decide_run_request<T, E, F, Fut, U>(
        &self,
        operator: &Caller,
        investigation: &str,
        event_id: &str,
        decision: RunDecision,
        start: F,
        undo: U,
    ) -> std::result::Result<(RunRequestView, Option<T>), E>
    where
        F: FnOnce(RunRequestView) -> Fut,
        Fut: Future<Output = std::result::Result<(String, T), E>>,
        U: FnOnce(T),
        E: From<LedgerError>,
    {
        if operator.actor.kind != ActorKind::Operator || !operator.viewer.is_operator() {
            return Err(LedgerError::forbidden("Only the operator decides run requests").into());
        }
        let _open = self.writes.read().await;
        let _replay = self.writable()?;
        let inv = self.writable_inv(operator, investigation)?;
        let mut writer = self.lock_writer(&inv).await?;
        let view = self
            .request_views(&inv, writer.epoch)
            .await?
            .into_iter()
            .find(|view| view.event_id == event_id)
            .ok_or(LedgerError::NotFound)?;
        if view.decided() {
            return Err(LedgerError::Conflict("That run request is already decided".into()).into());
        }
        if decision == RunDecision::Approve && !view.pending() {
            return Err(LedgerError::Conflict(format!(
                "That run request can no longer be approved ({})",
                view.stale_reason
                    .as_deref()
                    .unwrap_or("stale")
                    .replace('_', " ")
            ))
            .into());
        }
        let (decided, run_id, extra) = match decision {
            RunDecision::Approve => {
                let (run_id, extra) = start(view).await?;
                (Decision::Approved, Some(run_id), Some(extra))
            }
            RunDecision::Reject => (Decision::Rejected, None, None),
        };
        let mut data = json!({"request": event_id, "decision": decided});
        if let Some(run_id) = &run_id {
            data["run_id"] = json!(run_id);
        }
        let draft = Draft::new(EventKind::RunRequestDecided, "")
            .with_data(data)
            .in_thread(event_id);
        let written = async {
            if self.fail_next_decision.swap(false, Ordering::SeqCst) {
                return Err(LedgerError::Io(std::io::Error::other(
                    "injected decision write failure",
                )));
            }
            match self
                .prepare(operator, &inv, &writer, &[], draft, true)
                .await?
            {
                // A run already started: its decision may use the reserve.
                Prepared::New(line, event) => {
                    self.commit(&inv, &mut writer, vec![(line, event)], true)
                        .await
                }
                Prepared::Existing(_) => Err(LedgerError::Conflict(
                    "That run request is already decided".into(),
                )),
            }
        }
        .await;
        if let Err(error) = written {
            if let Some(extra) = extra {
                undo(extra);
            }
            return Err(error.into());
        }
        let view = self
            .request_views(&inv, writer.epoch)
            .await?
            .into_iter()
            .find(|view| view.event_id == event_id)
            .ok_or(LedgerError::NotFound)?;
        Ok((view, extra))
    }
}
