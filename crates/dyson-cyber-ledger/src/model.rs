//! The event record: one JSON object per segment line.
//!
//! The server sets every authority field (`id`, `seq`, `epoch`, `prev`,
//! `at`, `actor`, `thread_id`); a caller supplies a [`Draft`]. Kind-specific
//! structured fields (a finding's key, a relation's endpoints, a tool call's
//! summary) live in `data`, which the server validates per kind.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// The event schema version.
pub const SCHEMA: u32 = 1;
/// `body` at most 8 KiB of UTF-8.
pub const MAX_BODY: usize = 8 * 1024;
/// A whole event line at most 16 KiB.
pub const MAX_LINE: usize = 16 * 1024;
/// At most 16 refs.
pub const MAX_REFS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Note,
    Question,
    Reply,
    Hypothesis,
    Observation,
    Review,
    FindingCreated,
    FindingEvidence,
    FindingStatusProposed,
    FindingStatus,
    RunLinked,
    SessionLinked,
    ScanLinked,
    TargetCreated,
    TargetAlias,
    TargetRelation,
    ToolCall,
    AgentAttached,
    AgentDetached,
    ReadGranted,
    CaptureGap,
    Recovery,
    /// Title, target description and program reference. The design says
    /// these are events but names no kind; see DESIGN-NOTES.md.
    InvestigationUpdated,
    /// A run an attached analyst proposes; nothing starts until the
    /// operator approves it (`docs/plans/glitch_companion_agent.md`).
    RunRequest,
    /// The operator's approval (with the run started) or rejection of a
    /// `run_request`. Written only by the approve and reject routes.
    RunRequestDecided,
    /// A unit of work agents claim with a lease. Its ID is its own event ID
    /// and it is always a thread root.
    TaskCreated,
    /// A claim (or a renewal) of a task, with the server-computed
    /// `lease_until`. In the task's thread.
    TaskClaimed,
    /// The holder gives a task back. In the task's thread.
    TaskReleased,
    /// The holder's result (`done` or `failed`). In the task's thread.
    TaskCompleted,
}

impl EventKind {
    pub const ALL: [EventKind; 29] = [
        Self::Note,
        Self::Question,
        Self::Reply,
        Self::Hypothesis,
        Self::Observation,
        Self::Review,
        Self::FindingCreated,
        Self::FindingEvidence,
        Self::FindingStatusProposed,
        Self::FindingStatus,
        Self::RunLinked,
        Self::SessionLinked,
        Self::ScanLinked,
        Self::TargetCreated,
        Self::TargetAlias,
        Self::TargetRelation,
        Self::ToolCall,
        Self::AgentAttached,
        Self::AgentDetached,
        Self::ReadGranted,
        Self::CaptureGap,
        Self::Recovery,
        Self::InvestigationUpdated,
        Self::RunRequest,
        Self::RunRequestDecided,
        Self::TaskCreated,
        Self::TaskClaimed,
        Self::TaskReleased,
        Self::TaskCompleted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Question => "question",
            Self::Reply => "reply",
            Self::Hypothesis => "hypothesis",
            Self::Observation => "observation",
            Self::Review => "review",
            Self::FindingCreated => "finding_created",
            Self::FindingEvidence => "finding_evidence",
            Self::FindingStatusProposed => "finding_status_proposed",
            Self::FindingStatus => "finding_status",
            Self::RunLinked => "run_linked",
            Self::SessionLinked => "session_linked",
            Self::ScanLinked => "scan_linked",
            Self::TargetCreated => "target_created",
            Self::TargetAlias => "target_alias",
            Self::TargetRelation => "target_relation",
            Self::ToolCall => "tool_call",
            Self::AgentAttached => "agent_attached",
            Self::AgentDetached => "agent_detached",
            Self::ReadGranted => "read_granted",
            Self::CaptureGap => "capture_gap",
            Self::Recovery => "recovery",
            Self::InvestigationUpdated => "investigation_updated",
            Self::RunRequest => "run_request",
            Self::RunRequestDecided => "run_request_decided",
            Self::TaskCreated => "task_created",
            Self::TaskClaimed => "task_claimed",
            Self::TaskReleased => "task_released",
            Self::TaskCompleted => "task_completed",
        }
    }

    /// Conversation kinds a capability may post (`post`, formerly
    /// `post_note`).
    pub fn is_conversation(self) -> bool {
        matches!(
            self,
            Self::Note | Self::Question | Self::Reply | Self::Hypothesis | Self::Observation
        )
    }

    /// The task kinds after creation: each names its task in `data.task`
    /// and lands in the task's thread.
    pub fn is_task_step(self) -> bool {
        matches!(
            self,
            Self::TaskClaimed | Self::TaskReleased | Self::TaskCompleted
        )
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who wrote an event. Serialized as one lowercase word; any word that is
/// not a reserved kind is a harness ID (`strix`, `mantis`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ActorKind {
    /// A person Swarm authenticated (stamped user ID).
    Operator,
    /// A VM process on the TCP API. Has no user, so in practice it can
    /// neither read nor write (see `authz`).
    Local,
    /// Glitch's parent agent (with `session_id`).
    Glitch,
    /// A harness run (with `run_id`); the string is the harness ID.
    Harness(String),
    /// An attached agent (with `attachment_id` and `user_id`); what it may
    /// write depends on its role (`authz::may_write_as`).
    Attached,
    /// Deterministic import code (with `source`).
    Importer,
    /// The ledger itself: `recovery`, and links made at creation.
    Server,
}

const RESERVED_ACTORS: [&str; 6] = [
    "operator", "local", "glitch", "attached", "importer", "server",
];

/// A harness ID usable as an actor kind: `[a-z][a-z0-9_-]{0,31}` and not a
/// reserved actor word.
pub fn valid_harness(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        && !RESERVED_ACTORS.contains(&id)
}

impl ActorKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Operator => "operator",
            Self::Local => "local",
            Self::Glitch => "glitch",
            Self::Harness(id) => id,
            Self::Attached => "attached",
            Self::Importer => "importer",
            Self::Server => "server",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "operator" => Self::Operator,
            "local" => Self::Local,
            "glitch" => Self::Glitch,
            "attached" => Self::Attached,
            "importer" => Self::Importer,
            "server" => Self::Server,
            other if valid_harness(other) => Self::Harness(other.to_owned()),
            _ => return None,
        })
    }
}

impl Serialize for ActorKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ActorKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("unknown actor kind"))
    }
}

/// The writer, set by the server from the channel and capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub kind: ActorKind,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub attachment_id: Option<String>,
    pub user_id: Option<String>,
    /// For the importer: the source it read (`glitch`, `strix`, `mantis`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Actor {
    pub(crate) fn new(kind: ActorKind) -> Self {
        Self {
            kind,
            run_id: None,
            session_id: None,
            attachment_id: None,
            user_id: None,
            source: None,
        }
    }

    /// Identity for idempotency: an `idempotency_key` is unique per actor.
    pub fn key(&self) -> String {
        let part = |value: &Option<String>| value.as_deref().unwrap_or("").to_owned();
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.kind.as_str(),
            part(&self.run_id),
            part(&self.session_id),
            part(&self.attachment_id),
            part(&self.user_id),
            part(&self.source)
        )
    }
}

/// Where an event's text came from. Drives labelling and wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Taint {
    /// A person wrote it.
    Operator,
    /// A model wrote it.
    Agent,
    /// Copied or summarised from tool output: possibly chosen by the target.
    Tool,
    /// Written by the ledger itself (`recovery`). See DESIGN-NOTES.md.
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Run,
    Session,
    Finding,
    /// A report file of a run: `id` is the run, `name` the file, checked
    /// against the run's report allowlist ([`crate::RunFacts::has_report`]).
    Report,
    ToolCall,
    /// A nested Mantis scan: `id` is the scan, `run_id` its Strix run.
    Scan,
    Target,
    Event,
    Investigation,
}

/// A typed link the server resolves before accepting an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub kind: RefKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Tag attributes for a `target` ref: identity never includes them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

impl Ref {
    pub fn new(kind: RefKind, id: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
            run_id: None,
            name: None,
            version: None,
            branch: None,
            commit: None,
        }
    }

    pub fn run(id: impl Into<String>) -> Self {
        Self::new(RefKind::Run, id)
    }

    pub fn target(id: impl Into<String>) -> Self {
        Self::new(RefKind::Target, id)
    }
}

/// One accepted event, exactly as written to its segment line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub schema: u32,
    pub id: String,
    pub seq: u64,
    pub epoch: u64,
    pub prev: String,
    pub at: String,
    pub actor: Actor,
    pub kind: EventKind,
    pub thread_id: String,
    pub body: String,
    #[serde(default)]
    pub refs: Vec<Ref>,
    pub taint: Taint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl Event {
    /// The investigation this event belongs to (from its ID).
    pub fn investigation(&self) -> &str {
        self.id.split(':').nth(1).unwrap_or_default()
    }
}

/// What a caller asks to append. The server fills in everything else.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub kind: EventKind,
    pub body: String,
    /// The event this one continues: its thread is joined. A `reply` needs it.
    pub thread: Option<String>,
    pub refs: Vec<Ref>,
    /// Kind-specific fields; see the `validate` module.
    pub data: Value,
    /// Requested taint; `None` takes the actor's default.
    pub taint: Option<Taint>,
    pub idempotency_key: Option<String>,
    /// Importer only: the unique key of the source record.
    pub source_key: Option<String>,
    /// Importer only: when the source recorded it.
    pub native_at: Option<String>,
}

impl Draft {
    pub fn new(kind: EventKind, body: impl Into<String>) -> Self {
        Self {
            kind,
            body: body.into(),
            thread: None,
            refs: Vec::new(),
            data: Value::Null,
            taint: None,
            idempotency_key: None,
            source_key: None,
            native_at: None,
        }
    }

    pub fn note(body: impl Into<String>) -> Self {
        Self::new(EventKind::Note, body)
    }

    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }

    #[must_use]
    pub fn with_ref(mut self, reference: Ref) -> Self {
        self.refs.push(reference);
        self
    }

    #[must_use]
    pub fn in_thread(mut self, event_id: impl Into<String>) -> Self {
        self.thread = Some(event_id.into());
        self
    }

    #[must_use]
    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    #[must_use]
    pub fn with_source_key(mut self, key: impl Into<String>) -> Self {
        self.source_key = Some(key.into());
        self
    }

    #[must_use]
    pub fn with_taint(mut self, taint: Taint) -> Self {
        self.taint = Some(taint);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_serialize_as_their_names() {
        for kind in EventKind::ALL {
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                Value::String(kind.as_str().into())
            );
        }
    }

    #[test]
    fn actor_kinds_round_trip_and_harness_ids_are_checked() {
        for text in [
            "operator", "local", "glitch", "attached", "importer", "server", "strix", "mantis",
        ] {
            let kind: ActorKind = serde_json::from_value(Value::String(text.into())).unwrap();
            assert_eq!(kind.as_str(), text);
        }
        assert!(serde_json::from_value::<ActorKind>(Value::String("Strix".into())).is_err());
        assert!(!valid_harness("glitch"));
        assert!(valid_harness("apitest"));
    }
}
