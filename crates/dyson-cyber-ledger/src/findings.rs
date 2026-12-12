//! Ledger findings: key `(run_id, native id)`, status in force (operator
//! only) and proposals from everyone else. Facts about runs come from the
//! caller through [`RunFacts`], so the ledger never reads `run.json`.

use serde::{Deserialize, Serialize};

use crate::model::{Actor, Event, EventKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Candidate,
    Reproduced,
    NotReproduced,
    Rejected,
    Duplicate,
    ReadyForReview,
}

impl FindingStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Candidate => "candidate",
            Self::Reproduced => "reproduced",
            Self::NotReproduced => "not_reproduced",
            Self::Rejected => "rejected",
            Self::Duplicate => "duplicate",
            Self::ReadyForReview => "ready_for_review",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()
    }

    /// Statuses anyone may propose. `ready_for_review` and `duplicate` are
    /// the operator's alone, and `candidate` is where every finding starts.
    pub fn proposable(self) -> bool {
        matches!(
            self,
            Self::Reproduced | Self::NotReproduced | Self::Rejected
        )
    }
}

/// How a run ended, as far as the ledger cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Active,
    /// `completed`.
    Completed,
    /// `findings`.
    Findings,
    /// Cancelled, interrupted, paused or failed.
    Other,
}

impl RunState {
    /// Finished as `completed` or `findings`: may support `reproduced`.
    pub fn finished_cleanly(self) -> bool {
        matches!(self, Self::Completed | Self::Findings)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFact {
    /// The user who started the run; `None` for older runs.
    pub user_id: Option<String>,
    pub state: RunState,
    /// The parent-agent session that started the run, if one did.
    pub session_id: Option<String>,
    /// The investigation the run was filed in when it started (for a
    /// nested scan, its parent run's); `None` for an unfiled run. Only the
    /// operator may cite an unfiled run.
    pub investigation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFact {
    pub user_id: Option<String>,
    /// The investigation the session was filed in, if any.
    pub investigation: Option<String>,
}

/// What the ledger needs to know about Glitch's runs and sessions. The
/// caller (Glitch's router) implements it over `Runs` and the session store.
pub trait RunFacts: Send + Sync {
    fn run(&self, run_id: &str) -> Option<RunFact>;
    fn session(&self, session_id: &str) -> Option<SessionFact>;
    /// Whether `name` is one of the run's allowlisted report files.
    fn has_report(&self, run_id: &str, name: &str) -> bool;
}

/// A [`RunFacts`] that knows nothing: every run and session is unknown.
pub struct NoRuns;

impl RunFacts for NoRuns {
    fn run(&self, _: &str) -> Option<RunFact> {
        None
    }

    fn session(&self, _: &str) -> Option<SessionFact> {
        None
    }

    fn has_report(&self, _: &str, _: &str) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Proposal {
    pub event_id: String,
    pub status: FindingStatus,
    pub actor: Actor,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FindingView {
    /// The `finding_created` event's ID.
    pub id: String,
    pub run_id: String,
    pub native_id: String,
    /// Copied from the source; `taint` says who wrote it.
    pub title: String,
    pub created_by: Actor,
    pub created_at: String,
    /// In force: `candidate` until the operator writes `finding_status`.
    pub status: FindingStatus,
    pub status_event: Option<String>,
    /// Proposals made since the status in force was set.
    pub open_proposals: Vec<Proposal>,
    pub evidence: Vec<String>,
    pub reviews: Vec<String>,
}

fn finding_of(event: &Event) -> Option<&str> {
    event.data.get("finding").and_then(|value| value.as_str())
}

fn status_of(event: &Event) -> Option<FindingStatus> {
    serde_json::from_value(event.data.get("status")?.clone()).ok()
}

/// Fold one investigation's finding events (in `seq` order) into views.
pub(crate) fn fold(events: &[Event]) -> Vec<FindingView> {
    let mut findings: Vec<FindingView> = Vec::new();
    let find = |findings: &mut Vec<FindingView>, id: &str| findings.iter().position(|f| f.id == id);
    for event in events {
        match event.kind {
            EventKind::FindingCreated => {
                let field = |key: &str| {
                    event
                        .data
                        .get(key)
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_owned()
                };
                findings.push(FindingView {
                    id: event.id.clone(),
                    run_id: field("run_id"),
                    native_id: field("native_id"),
                    title: field("title"),
                    created_by: event.actor.clone(),
                    created_at: event.at.clone(),
                    status: FindingStatus::Candidate,
                    status_event: None,
                    open_proposals: Vec::new(),
                    evidence: Vec::new(),
                    reviews: Vec::new(),
                });
            }
            EventKind::FindingEvidence
            | EventKind::FindingStatusProposed
            | EventKind::FindingStatus
            | EventKind::Review => {
                let Some(index) = finding_of(event).and_then(|id| find(&mut findings, id)) else {
                    continue;
                };
                let finding = &mut findings[index];
                match event.kind {
                    EventKind::FindingEvidence => finding.evidence.push(event.id.clone()),
                    EventKind::Review => finding.reviews.push(event.id.clone()),
                    EventKind::FindingStatusProposed => {
                        if let Some(status) = status_of(event) {
                            finding.open_proposals.push(Proposal {
                                event_id: event.id.clone(),
                                status,
                                actor: event.actor.clone(),
                                at: event.at.clone(),
                            });
                        }
                    }
                    _ => {
                        if let Some(status) = status_of(event) {
                            finding.status = status;
                            finding.status_event = Some(event.id.clone());
                            finding.open_proposals.clear();
                        }
                    }
                }
            }
            _ => {}
        }
    }
    findings
}
