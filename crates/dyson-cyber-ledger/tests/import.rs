//! Importers: acceptance step 2 (parent-agent sessions) and step 4
//! (native histories, nested scans, secrets, retests, findings).

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::*;
use dyson_cyber_ledger::{
    Event, EventKind, FindingStatus, ImportLimits, ImportTarget, Importer, Ledger, RunInfo,
    RunState, Viewer,
};
use serde_json::{Value, json};
use sqlx::ConnectOptions;
use sqlx::sqlite::SqliteConnectOptions;

const USER: &str = "auth0|alice";

struct World {
    fixture: Fixture,
    ledger: Arc<Ledger>,
    target: ImportTarget,
    workspace: PathBuf,
}

async fn world() -> World {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let inv = investigation(&ledger, USER, "Imports").await;
    let workspace = fixture.dir.path().join("workspace");
    World {
        target: ImportTarget {
            user_id: USER.into(),
            investigation: inv,
        },
        fixture,
        ledger,
        workspace,
    }
}

impl World {
    fn importer(&self, limits: ImportLimits) -> Importer {
        Importer::new(
            self.ledger.clone(),
            self.fixture.state_dir().join("cursors.json"),
            limits,
        )
    }

    async fn events(&self) -> Vec<Event> {
        let viewer = Viewer::operator(USER).unwrap();
        let mut out = Vec::new();
        loop {
            let after = out.last().map_or(0, |e: &Event| e.seq);
            let page = self
                .ledger
                .events_after(&viewer, &self.target.investigation, after, 200)
                .await
                .unwrap();
            if page.is_empty() {
                return out;
            }
            out.extend(page);
        }
    }

    async fn calls(&self) -> Vec<Event> {
        self.events()
            .await
            .into_iter()
            .filter(|e| e.kind == EventKind::ToolCall)
            .collect()
    }

    fn run(&self, harness: &str, target: &str, params: Value, state: RunState) -> RunInfo {
        let id = self.fixture.runs.add_run(Some(USER), state);
        self.fixture.runs.file(&id, &self.target.investigation);
        let dir = self.workspace.join("kb/testing").join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        RunInfo {
            id,
            harness: harness.into(),
            target: target.into(),
            params,
            dir,
            status: Some("completed".into()),
        }
    }

    /// Every byte the ledger wrote.
    fn segments_text(&self) -> String {
        let mut text = String::new();
        let dir = self.fixture.inv_dir(USER, &self.target.investigation);
        for name in self.fixture.segments(USER, &self.target.investigation) {
            text.push_str(&std::fs::read_to_string(dir.join(name)).unwrap());
        }
        text
    }
}

async fn database(path: &Path, schema: &str) -> sqlx::SqliteConnection {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut conn = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::query(schema).execute(&mut conn).await.unwrap();
    conn
}

async fn strix_db(path: &Path) -> sqlx::SqliteConnection {
    database(path, "CREATE TABLE agent_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, message_data TEXT, created_at TEXT DEFAULT CURRENT_TIMESTAMP)").await
}

async fn strix_row(conn: &mut sqlx::SqliteConnection, item: Value) {
    sqlx::query("INSERT INTO agent_messages (session_id, message_data) VALUES ('agent-1', ?)")
        .bind(item.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
}

async fn mantis_db(path: &Path) -> sqlx::SqliteConnection {
    database(path, "CREATE TABLE events (id TEXT, app_name TEXT, user_id TEXT, session_id TEXT, timestamp REAL, event_data TEXT)").await
}

async fn mantis_row(conn: &mut sqlx::SqliteConnection, ts: f64, parts: Value) {
    sqlx::query("INSERT INTO events VALUES (?, 'mantis', 'user', 's1', ?, ?)")
        .bind(format!("e{ts}"))
        .bind(ts)
        .bind(
            json!({"author": "researcher", "content": {"role": "model", "parts": parts}})
                .to_string(),
        )
        .execute(&mut *conn)
        .await
        .unwrap();
}

fn status(event: &Event) -> &str {
    event.data["status"].as_str().unwrap()
}

#[tokio::test]
async fn parent_agent_sessions_import_by_seq_with_every_status() {
    let world = world().await;
    let session = world.fixture.runs.add_session(Some(USER));
    world
        .fixture
        .runs
        .file_session(&session, &world.target.investigation);
    let run = world
        .fixture
        .runs
        .add_session_run(Some(USER), RunState::Completed, Some(&session));
    let root = world.workspace.join("kb/glitch");
    let file = root.join(&session).join("events.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lines = |events: &[Value]| {
        events
            .iter()
            .map(|e| e.to_string() + "\n")
            .collect::<String>()
    };
    let first = [
        json!({"seq": 1, "at": 1.0, "type": "user", "text": "test the shop"}),
        json!({"seq": 2, "at": 2.0, "type": "tool_call", "call_id": "c1", "tool": "strix_scan", "arguments": {"target": "https://shop.example.com/?token=SECRETQ", "instruction": "password is hunter2SECRET"}, "harness": "strix"}),
        json!({"seq": 3, "at": 3.0, "type": "tool_run", "call_id": "c1", "run_id": run}),
        json!({"seq": 4, "at": 4.0, "type": "tool_result", "call_id": "c1", "ok": true, "summary": "Strix finished: 2 findings"}),
        json!({"seq": 5, "at": 5.0, "type": "tool_call", "call_id": "c2", "tool": "list_runs", "arguments": {}}),
        json!({"seq": 6, "at": 6.0, "type": "stopped"}),
        json!({"seq": 7, "at": 7.0, "type": "tool_call", "call_id": "c3", "tool": "strix_scan", "arguments": {"target": "https://new.example.com"}}),
        json!({"seq": 8, "at": 8.0, "type": "approval_request", "call_id": "c3", "kind": "engagement_boundary", "host": "new.example.com"}),
    ];
    std::fs::write(&file, lines(&first)).unwrap();
    let importer = world.importer(ImportLimits::default());
    importer
        .import_session(&world.target, &root, &session)
        .await
        .unwrap();
    let calls = world.calls().await;
    let statuses: Vec<(&str, &str)> = calls
        .iter()
        .map(|c| (c.data["call_id"].as_str().unwrap(), status(c)))
        .collect();
    assert_eq!(
        statuses,
        [
            ("c1", "ok"),
            ("c2", "interrupted"),
            ("c3", "awaiting_approval")
        ]
    );
    assert_eq!(calls[0].data["run_id"], run.as_str());
    assert_eq!(
        calls[0].data["arguments"],
        json!({"target": "https://shop.example.com/"})
    );
    assert_eq!(
        calls[0].data["result_excerpt"],
        "Strix finished: 2 findings"
    );
    // The operator declines; the call ends as refused.
    let more = [
        json!({"seq": 9, "at": 9.0, "type": "approval", "call_id": "c3", "granted": false, "host": "new.example.com"}),
        json!({"seq": 10, "at": 10.0, "type": "tool_result", "call_id": "c3", "ok": false, "summary": "The operator declined to authorize new.example.com."}),
    ];
    std::fs::write(&file, lines(&first) + &lines(&more)).unwrap();
    let report = importer
        .import_session(&world.target, &root, &session)
        .await
        .unwrap();
    assert_eq!(report.appended, 1);
    let calls = world.calls().await;
    assert_eq!(status(calls.last().unwrap()), "refused");
    // Re-importing from zero (cursors lost) adds nothing.
    drop(importer);
    std::fs::remove_file(world.fixture.state_dir().join("cursors.json")).unwrap();
    let fresh = world.importer(ImportLimits::default());
    let report = fresh
        .import_session(&world.target, &root, &session)
        .await
        .unwrap();
    assert_eq!(report.appended, 0);
    assert_eq!(report.existing, 4);
    assert_eq!(world.calls().await.len(), 4);
    assert!(!world.segments_text().contains("SECRET"));
}

#[tokio::test]
async fn strix_calls_pair_by_id_gaps_are_stated_and_secrets_stay_out() {
    let world = world().await;
    let run = world.run(
        "strix",
        "https://shop.example.com",
        json!({}),
        RunState::Findings,
    );
    let mut conn = strix_db(&run.dir.join("strix_runs/shop/.state/agents.db")).await;
    strix_row(
        &mut conn,
        json!({"type": "message", "role": "user", "content": "go"}),
    )
    .await;
    strix_row(&mut conn, json!({"type": "function_call", "call_id": "c1", "name": "send_request",
        "arguments": json!({"method": "GET", "url": "https://shop.example.com/api?api_key=SECRET1", "headers": {"Authorization": "Bearer SECRET2"}}).to_string()})).await;
    strix_row(
        &mut conn,
        json!({"type": "function_call", "name": "send_request", "arguments": "{}"}),
    )
    .await;
    strix_row(&mut conn, json!({"type": "function_call_output", "call_id": "c1",
        "output": "HTTP/1.1 200 OK\nSet-Cookie: session=SECRET3; HttpOnly\nkey AKIAIOSFODNN7EXAMPLE"})).await;
    strix_row(&mut conn, json!({"type": "function_call", "call_id": "c2", "name": "terminal_execute",
        "arguments": json!({"command": "curl -H 'Authorization: Bearer SECRET4' https://x"}).to_string()})).await;
    strix_row(
        &mut conn,
        json!({"type": "function_call", "call_id": "c3", "name": "weird_tool",
        "arguments": json!({"password": "SECRET5", "note": "x"}).to_string()}),
    )
    .await;
    strix_row(&mut conn, json!({"type": "function_call_output", "call_id": "c3", "output": "login ok password=SECRET6 done"})).await;
    let importer = world.importer(ImportLimits::default());
    // While the run is active, an open call stays open.
    importer
        .import_run_tools(&world.target, &run, false)
        .await
        .unwrap();
    let calls = world.calls().await;
    assert_eq!(calls.len(), 2);
    let c1 = calls.iter().find(|c| c.data["call_id"] == "c1").unwrap();
    assert_eq!(status(c1), "ok");
    assert_eq!(
        c1.data["arguments"],
        json!({"method": "GET", "url": "https://shop.example.com/api"})
    );
    assert_eq!(c1.data["native_session"], "agent-1");
    let c3 = calls.iter().find(|c| c.data["call_id"] == "c3").unwrap();
    assert_eq!(c3.data["content_state"], "withheld");
    assert_eq!(
        c3.data["arguments"],
        json!({"note": null, "password": null})
    );
    let gaps: Vec<Event> = world
        .events()
        .await
        .into_iter()
        .filter(|e| e.kind == EventKind::CaptureGap)
        .collect();
    assert_eq!(gaps.len(), 1, "the ID-less call");
    // At run end the open call is closed as unpaired.
    importer.import_run_end(&world.target, &run).await.unwrap();
    let calls = world.calls().await;
    assert_eq!(calls.len(), 3);
    assert_eq!(
        status(calls.iter().find(|c| c.data["call_id"] == "c2").unwrap()),
        "unpaired"
    );
    let text = world.segments_text();
    for secret in [
        "SECRET1",
        "SECRET2",
        "SECRET3",
        "SECRET4",
        "SECRET5",
        "SECRET6",
        "AKIAIOSFODNN7EXAMPLE",
    ] {
        assert!(!text.contains(secret), "{secret} reached a segment");
    }
    // Exactly once across a rescan from zero.
    std::fs::remove_file(world.fixture.state_dir().join("cursors.json")).unwrap();
    let again = world.importer(ImportLimits::default());
    let report = again.import_run_end(&world.target, &run).await.unwrap();
    assert_eq!(report.appended, 0, "{report:?}");
}

#[tokio::test]
async fn a_history_past_20000_rows_imports_incrementally() {
    let world = world().await;
    let run = world.run(
        "strix",
        "https://big.example.com",
        json!({}),
        RunState::Completed,
    );
    let mut conn = strix_db(&run.dir.join("strix_runs/big/.state/agents.db")).await;
    sqlx::query("BEGIN").execute(&mut conn).await.unwrap();
    for n in 0..10_050 {
        strix_row(&mut conn, json!({"type": "function_call", "call_id": format!("c{n}"), "name": "send_request", "arguments": json!({"method": "GET", "url": format!("https://big.example.com/{n}")}).to_string()})).await;
        strix_row(
            &mut conn,
            json!({"type": "function_call_output", "call_id": format!("c{n}"), "output": "200"}),
        )
        .await;
    }
    sqlx::query("COMMIT").execute(&mut conn).await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent_messages")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert!(rows > 20_000);
    let importer = world.importer(ImportLimits {
        rows_per_batch: 1000,
        ..ImportLimits::default()
    });
    let report = importer
        .import_run_tools(&world.target, &run, true)
        .await
        .unwrap();
    assert_eq!(report.appended, 10_050);
    assert_eq!(world.calls().await.len(), 10_050);
}

#[tokio::test]
async fn a_run_stops_at_its_tool_event_limit_with_one_gap() {
    let world = world().await;
    let run = world.run(
        "strix",
        "https://limit.example.com",
        json!({}),
        RunState::Completed,
    );
    let mut conn = strix_db(&run.dir.join("strix_runs/l/.state/agents.db")).await;
    for n in 0..8 {
        strix_row(&mut conn, json!({"type": "function_call", "call_id": format!("c{n}"), "name": "think", "arguments": "{}"})).await;
        strix_row(
            &mut conn,
            json!({"type": "function_call_output", "call_id": format!("c{n}"), "output": "ok"}),
        )
        .await;
    }
    let importer = world.importer(ImportLimits {
        tool_events_per_run: 5,
        rows_per_batch: 4,
    });
    importer
        .import_run_tools(&world.target, &run, true)
        .await
        .unwrap();
    assert_eq!(world.calls().await.len(), 5);
    let gaps: Vec<Event> = world
        .events()
        .await
        .into_iter()
        .filter(|e| e.kind == EventKind::CaptureGap)
        .collect();
    assert_eq!(gaps.len(), 1);
    assert!(gaps[0].body.contains("reached 5 tool events"));
}

#[tokio::test]
async fn mantis_and_nested_scans_pair_calls_and_link_the_scan() {
    let world = world().await;
    let strix_run = world.run(
        "strix",
        "https://shop.example.com",
        json!({}),
        RunState::Completed,
    );
    let mut nested = mantis_db(&strix_run.dir.join("mantis-scans/scan-1/.state/sessions.db")).await;
    mantis_row(&mut nested, 1.0, json!([{"function_call": {"id": "m1", "name": "read_file", "args": {"path": "src/app.py", "token": "SECRET7"}}}])).await;
    mantis_row(&mut nested, 2.0, json!([{"function_response": {"id": "m1", "name": "read_file", "response": {"result": "def handler(): pass"}}}])).await;
    mantis_row(
        &mut nested,
        3.0,
        json!([{"functionCall": {"name": "grep", "args": {}}}]),
    )
    .await;
    let mantis_run = world.run(
        "mantis",
        "o/n@main",
        json!({"repository": "https://github.com/o/n", "branch": "main"}),
        RunState::Completed,
    );
    let mut own = mantis_db(&mantis_run.dir.join(".state/sessions.db")).await;
    mantis_row(
        &mut own,
        1.0,
        json!([{"function_call": {"id": "x1", "name": "list_dir", "args": {}}}]),
    )
    .await;
    mantis_row(&mut own, 2.0, json!([{"function_response": {"id": "x1", "name": "list_dir", "response": {"error": "denied"}}}])).await;
    let importer = world.importer(ImportLimits::default());
    importer
        .import_run_end(&world.target, &strix_run)
        .await
        .unwrap();
    importer
        .import_run_end(&world.target, &mantis_run)
        .await
        .unwrap();
    let events = world.events().await;
    let linked: Vec<&Event> = events
        .iter()
        .filter(|e| e.kind == EventKind::ScanLinked)
        .collect();
    assert_eq!(linked.len(), 1);
    assert_eq!(
        linked[0].data,
        json!({"run_id": strix_run.id, "scan_id": "scan-1"})
    );
    let calls = world.calls().await;
    let m1 = calls.iter().find(|c| c.data["call_id"] == "m1").unwrap();
    assert_eq!(m1.data["scan_id"], "scan-1");
    assert_eq!(m1.data["source"], "mantis");
    assert_eq!(status(m1), "ok");
    let x1 = calls.iter().find(|c| c.data["call_id"] == "x1").unwrap();
    assert_eq!(status(x1), "error");
    assert!(x1.data["scan_id"].is_null());
    let gaps: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == EventKind::CaptureGap)
        .map(|e| e.body.as_str())
        .collect();
    assert_eq!(
        gaps.iter()
            .filter(|b| b.contains("without a call ID"))
            .count(),
        1,
        "the ID-less Mantis part: {gaps:?}"
    );
    // The Strix run itself left no agents.db: that is stated too.
    assert!(gaps.iter().any(|b| b.contains("No strix history")));
    assert!(!world.segments_text().contains("SECRET7"));
    // A Strix run without any history says so at run end.
    let empty = world.run(
        "strix",
        "https://quiet.example.com",
        json!({}),
        RunState::Completed,
    );
    importer
        .import_run_end(&world.target, &empty)
        .await
        .unwrap();
    assert!(
        world
            .events()
            .await
            .iter()
            .any(|e| e.kind == EventKind::CaptureGap && e.body.contains("No strix history"))
    );
}

#[tokio::test]
async fn run_end_creates_candidates_and_a_summary_and_skips_conflicts() {
    let world = world().await;
    let run = world.run(
        "mantis",
        "o/n@main",
        json!({"repository": "https://github.com/o/n", "branch": "main"}),
        RunState::Findings,
    );
    std::fs::create_dir_all(run.dir.join("mantis")).unwrap();
    let findings = [
        json!({"id": "F-1", "title": "SQL injection in search", "severity": "high", "filepath": "app/search.py"}),
        json!({"title": "No id here", "severity": "low"}),
        json!({"title": "Suppressed", "status": "false_positive"}),
        json!({"title": "Squatted", "severity": "medium"}),
    ];
    std::fs::write(
        run.dir.join("mantis/findings.jsonl"),
        findings
            .iter()
            .map(|f| f.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    // Someone already used one key: the importer skips it with a gap.
    world
        .ledger
        .append(
            &operator(USER),
            &world.target.investigation,
            dyson_cyber_ledger::Draft::new(EventKind::FindingCreated, "")
                .with_data(json!({"run_id": run.id, "native_id": "m4", "title": "operator's"})),
        )
        .await
        .unwrap();
    let importer = world.importer(ImportLimits::default());
    importer.import_run_end(&world.target, &run).await.unwrap();
    let viewer = Viewer::operator(USER).unwrap();
    let mut listed: Vec<(String, String)> = world
        .ledger
        .findings(&viewer, &world.target.investigation)
        .await
        .unwrap()
        .into_iter()
        .map(|f| (f.native_id, f.title))
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            ("F-1".to_owned(), "SQL injection in search".to_owned()),
            ("m2".to_owned(), "No id here".to_owned()),
            ("m4".to_owned(), "operator's".to_owned()),
        ]
    );
    let events = world.events().await;
    assert!(
        events
            .iter()
            .any(|e| e.kind == EventKind::CaptureGap && e.body.contains("finding:"))
    );
    let summary = events
        .iter()
        .find(|e| e.kind == EventKind::Observation)
        .unwrap();
    assert_eq!(summary.actor.source.as_deref(), Some("mantis"));
    assert!(
        summary.body.contains("3 candidate finding(s)"),
        "{}",
        summary.body
    );
}

#[tokio::test]
async fn a_retest_verdict_proposes_and_never_sets_a_status() {
    let world = world().await;
    let source = world.run("surface", "shop.example.com", json!({}), RunState::Findings);
    std::fs::write(
        source.dir.join("glitch-findings.json"),
        json!({"schema": 1, "tool": "surface", "findings": [{"id": "F1", "title": "Open admin"}, {"title": "Second"}]}).to_string(),
    )
    .unwrap();
    let importer = world.importer(ImportLimits::default());
    importer
        .import_run_end(&world.target, &source)
        .await
        .unwrap();
    let viewer = Viewer::operator(USER).unwrap();
    let findings = world
        .ledger
        .findings(&viewer, &world.target.investigation)
        .await
        .unwrap();
    assert_eq!(
        findings
            .iter()
            .map(|f| f.native_id.as_str())
            .collect::<Vec<_>>(),
        ["F1", "g2"]
    );
    for (verdict, expected) in [
        ("still_open", Some(FindingStatus::Reproduced)),
        ("fixed", Some(FindingStatus::NotReproduced)),
        ("inconclusive", None),
    ] {
        let retest = world.run(
            "strix",
            "https://shop.example.com",
            json!({}),
            RunState::Completed,
        );
        std::fs::write(
            retest.dir.join("retest.json"),
            json!({"source_run": source.id, "finding": "F1", "title": "Open admin", "verdict": verdict, "summary": "Strix said so"}).to_string(),
        )
        .unwrap();
        importer
            .import_retest(&world.target, &retest)
            .await
            .unwrap();
        let finding = world
            .ledger
            .findings(&viewer, &world.target.investigation)
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.native_id == "F1")
            .unwrap();
        assert_eq!(
            finding.status,
            FindingStatus::Candidate,
            "no status in force"
        );
        if let Some(expected) = expected {
            assert_eq!(finding.open_proposals.last().unwrap().status, expected);
        }
    }
    let proposals = world
        .events()
        .await
        .into_iter()
        .filter(|e| e.kind == EventKind::FindingStatusProposed)
        .count();
    assert_eq!(proposals, 2);
    assert!(
        !world
            .events()
            .await
            .iter()
            .any(|e| e.kind == EventKind::FindingStatus)
    );
}

#[tokio::test]
async fn link_run_seeds_targets_and_proposes_a_handoff() {
    let world = world().await;
    let mantis = world.run(
        "mantis",
        "o/n@main",
        json!({"repository": "https://github.com/o/n", "branch": "main", "commit": "abc"}),
        RunState::Completed,
    );
    let strix = world.run(
        "strix",
        "https://Shop.Example.com/login",
        json!({"mantis_run": mantis.id}),
        RunState::Active,
    );
    let importer = world.importer(ImportLimits::default());
    let linked = importer
        .link_run(&world.target, &mantis, None)
        .await
        .unwrap();
    assert_eq!(linked.kind, EventKind::RunLinked);
    assert_eq!(
        linked
            .refs
            .iter()
            .find(|r| r.commit.is_some())
            .unwrap()
            .branch
            .as_deref(),
        Some("main")
    );
    importer
        .link_run(&world.target, &strix, Some(&mantis))
        .await
        .unwrap();
    // Linking again is idempotent.
    let again = importer
        .link_run(&world.target, &mantis, None)
        .await
        .unwrap();
    assert_eq!(again.id, linked.id);
    let viewer = Viewer::operator(USER).unwrap();
    let targets = world
        .ledger
        .targets(&viewer, &world.target.investigation)
        .await
        .unwrap();
    let keys: Vec<String> = targets.iter().map(|t| t.key.to_string()).collect();
    assert!(keys.contains(&"site:shop.example.com".to_owned()));
    assert!(keys.contains(&"repository:github.com/o/n".to_owned()));
    let site = targets
        .iter()
        .find(|t| t.key.to_string() == "site:shop.example.com")
        .unwrap();
    assert_eq!(site.relations.len(), 1);
    assert_eq!(
        site.relations[0].state,
        dyson_cyber_ledger::LinkState::Proposed
    );
    assert_eq!(site.relations[0].rel, "source_repository");
}
