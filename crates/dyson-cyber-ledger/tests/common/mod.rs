//! Shared fixtures: a ledger in a temporary workspace and fake run facts.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dyson_cyber_ledger::{
    Caller, Config, Draft, Event, Ledger, Limits, NewInvestigation, Ref, RestoreSignal, RunFact,
    RunFacts, RunState, SessionFact, TargetKey, TargetType, user_key,
};
use serde_json::json;

#[derive(Default)]
pub struct FakeRuns {
    runs: Mutex<HashMap<String, RunFact>>,
    sessions: Mutex<HashMap<String, SessionFact>>,
    reports: Mutex<HashSet<(String, String)>>,
}

impl FakeRuns {
    pub fn add_run(&self, user: Option<&str>, state: RunState) -> String {
        self.add_session_run(user, state, None)
    }

    /// A run started by a parent-agent session.
    pub fn add_session_run(
        &self,
        user: Option<&str>,
        state: RunState,
        session: Option<&str>,
    ) -> String {
        let id = uuid();
        self.runs.lock().unwrap().insert(
            id.clone(),
            RunFact {
                user_id: user.map(str::to_owned),
                state,
                session_id: session.map(str::to_owned),
                investigation: None,
            },
        );
        id
    }

    pub fn set_state(&self, run: &str, state: RunState) {
        if let Some(fact) = self.runs.lock().unwrap().get_mut(run) {
            fact.state = state;
        }
    }

    pub fn add_session(&self, user: Option<&str>) -> String {
        let id = uuid();
        self.sessions.lock().unwrap().insert(
            id.clone(),
            SessionFact {
                user_id: user.map(str::to_owned),
                investigation: None,
            },
        );
        id
    }

    /// File a run in an investigation (as `Runs::start` does).
    pub fn file(&self, run: &str, investigation: &str) {
        if let Some(fact) = self.runs.lock().unwrap().get_mut(run) {
            fact.investigation = Some(investigation.to_owned());
        }
    }

    /// File a session in an investigation.
    pub fn file_session(&self, session: &str, investigation: &str) {
        if let Some(fact) = self.sessions.lock().unwrap().get_mut(session) {
            fact.investigation = Some(investigation.to_owned());
        }
    }

    pub fn add_report(&self, run: &str, name: &str) {
        self.reports
            .lock()
            .unwrap()
            .insert((run.to_owned(), name.to_owned()));
    }
}

impl RunFacts for FakeRuns {
    fn run(&self, run_id: &str) -> Option<RunFact> {
        self.runs.lock().unwrap().get(run_id).cloned()
    }

    fn session(&self, session_id: &str) -> Option<SessionFact> {
        self.sessions.lock().unwrap().get(session_id).cloned()
    }

    fn has_report(&self, run_id: &str, name: &str) -> bool {
        self.reports
            .lock()
            .unwrap()
            .contains(&(run_id.to_owned(), name.to_owned()))
    }
}

pub fn uuid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("{:016x}{:016x}", std::process::id() as u64, n)
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub runs: Arc<FakeRuns>,
    pub limits: Limits,
    /// The VM boot the next `open` runs in.
    pub boot: Mutex<String>,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_limits(Limits::default())
    }

    pub fn with_limits(limits: Limits) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            runs: Arc::new(FakeRuns::default()),
            limits,
            boot: Mutex::new("boot-1".into()),
        }
    }

    pub fn root(&self) -> PathBuf {
        self.dir.path().join("kb/ledger")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.dir.path().join(".glitch-ledger")
    }

    pub fn config(&self) -> Config {
        Config {
            root: self.root(),
            state_dir: self.state_dir(),
            index_path: self.state_dir().join("index.sqlite"),
            instance_id: "vm-test".into(),
            facts: self.runs.clone(),
            limits: self.limits,
            boot_id: self.boot.lock().unwrap().clone(),
        }
    }

    /// Open read-only, without touching the gate.
    pub async fn open_closed(&self) -> Ledger {
        Ledger::open(self.config()).await.unwrap()
    }

    /// Open and pass the gate: the token if present, else "nothing to
    /// restore".
    pub async fn open(&self) -> Ledger {
        let ledger = self.open_closed().await;
        let gate = ledger
            .open_gate(RestoreSignal::NotApplicable)
            .await
            .unwrap();
        assert!(gate.writable(), "{gate:?}");
        ledger
    }

    pub fn inv_dir(&self, user: &str, id: &str) -> PathBuf {
        self.root()
            .join("users")
            .join(user_key(user))
            .join("investigations")
            .join(id)
    }

    /// Segment file names in order.
    pub fn segments(&self, user: &str, id: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.inv_dir(user, id))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("events-"))
            .collect();
        names.sort_by_key(|name| {
            let number = name
                .trim_end_matches(".jsonl")
                .rsplit('-')
                .next()
                .unwrap()
                .to_owned();
            number.parse::<u64>().unwrap()
        });
        names
    }

    /// Simulate a VM reboot (same volume).
    pub fn reboot(&self, boot: &str) {
        *self.boot.lock().unwrap() = boot.into();
    }

    pub fn remove_index(&self) {
        for name in ["index.sqlite", "index.sqlite-wal", "index.sqlite-shm"] {
            let _ = std::fs::remove_file(self.state_dir().join(name));
        }
    }
}

pub fn operator(user: &str) -> Caller {
    Caller::operator(user).unwrap()
}

pub async fn investigation(ledger: &Ledger, user: &str, title: &str) -> String {
    ledger
        .create_investigation(
            &operator(user),
            NewInvestigation {
                title: title.into(),
                target_description: format!("{title} target"),
                program: None,
            },
        )
        .await
        .unwrap()
        .id
}

pub async fn note(ledger: &Ledger, caller: &Caller, inv: &str, body: &str) -> Event {
    ledger.append(caller, inv, Draft::note(body)).await.unwrap()
}

pub async fn target(
    ledger: &Ledger,
    user: &str,
    inv: &str,
    kind: TargetType,
    value: &str,
) -> String {
    let key = TargetKey::new(kind, value);
    ledger
        .ensure_target(&operator(user), inv, &key, value)
        .await
        .unwrap()
}

pub async fn tagged_note(
    ledger: &Ledger,
    caller: &Caller,
    inv: &str,
    target: &str,
    body: &str,
) -> Event {
    ledger
        .append(caller, inv, Draft::note(body).with_ref(Ref::target(target)))
        .await
        .unwrap()
}

pub async fn relation(
    ledger: &Ledger,
    caller: &Caller,
    inv: &str,
    relation: &str,
    from: &str,
    to: &str,
    state: &str,
) -> Event {
    ledger
        .append(
            caller,
            inv,
            Draft::new(dyson_cyber_ledger::EventKind::TargetRelation, "")
                .with_data(json!({"relation": relation, "from": from, "to": to, "state": state})),
        )
        .await
        .unwrap()
}
