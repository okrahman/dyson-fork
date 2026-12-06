//! Regression tests for the second security review (2026-11-12): the gate
//! closes again on a restore status, in-flight writes never land after a
//! close, a cloned volume is a new volume, evidence is cited and read only
//! within the read set, and the library helpers the binary relies on
//! (attachments, capture cursors, session links and budgets, cached
//! watermarks).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use dyson_cyber_ledger::{
    AttachRequest, Caller, Draft, EventKind, ImportLimits, ImportTarget, Importer, Ledger,
    MirrorStatus, Principal, Ref, RefKind, ReportChunk, ReportReader, RestoreSignal, RunState,
    ToolSet, Viewer, WriteBudget, user_key,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ALICE: &str = "auth0|alice";

fn status(value: Value) -> MirrorStatus {
    MirrorStatus::parse(&value)
}

async fn history(ledger: &Ledger, inv: &str) -> Vec<dyson_cyber_ledger::Event> {
    ledger
        .events_after(&Viewer::operator(ALICE).unwrap(), inv, 0, 200)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_restore_status_closes_the_gate_and_a_completed_replay_reopens_in_a_new_epoch() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, ALICE, "Gate").await;
    let epoch = ledger.internal_status().volume_epoch;
    // A replay under way: read-only, and the same-boot shortcut does not
    // reopen it.
    ledger
        .apply_mirror_status(status(
            json!({"restore": "pending", "configured_since_start": true}),
        ))
        .await
        .unwrap();
    assert!(!ledger.gate().writable());
    let refused = ledger
        .append(&operator(ALICE), &inv, Draft::note("during replay"))
        .await
        .unwrap_err();
    assert_eq!(refused.status(), 409, "{refused}");
    assert!(
        !ledger
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );
    // Nothing was replayed after all: the same volume, the same epoch.
    ledger
        .apply_mirror_status(status(
            json!({"restore": "not_applicable", "configured_since_start": true}),
        ))
        .await
        .unwrap();
    assert!(ledger.gate().writable());
    assert_eq!(ledger.internal_status().volume_epoch, epoch);
    note(&ledger, &operator(ALICE), &inv, "after").await;
    // A replay completed that the token does not record: closed and
    // reopened through the normal path, in a new epoch with a recovery.
    let replayed =
        json!({"restore": "complete", "restore_id": "r-9", "configured_since_start": true});
    let applied = ledger
        .apply_mirror_status(status(replayed.clone()))
        .await
        .unwrap();
    assert!(applied.gate_writable);
    let reopened = ledger.internal_status().volume_epoch;
    assert!(reopened > epoch, "{reopened} > {epoch}");
    assert!(
        history(&ledger, &inv)
            .await
            .iter()
            .any(|e| e.kind == EventKind::Recovery && e.data["restore"] == "complete")
    );
    // The same status again changes nothing.
    ledger.apply_mirror_status(status(replayed)).await.unwrap();
    assert_eq!(ledger.internal_status().volume_epoch, reopened);
    let posted = note(&ledger, &operator(ALICE), &inv, "new epoch").await;
    assert_eq!(posted.epoch, reopened);
}

#[tokio::test]
async fn an_unconfigured_sidecar_on_another_boot_closes_the_gate() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    // The token says another boot wrote it (as after a reboot before the
    // gate was tried again).
    let token = fixture.state_dir().join("epoch");
    let mut value: Value = serde_json::from_slice(&std::fs::read(&token).unwrap()).unwrap();
    value["boot_id"] = json!("boot-0");
    std::fs::write(&token, value.to_string()).unwrap();
    ledger
        .apply_mirror_status(status(
            json!({"restore": "not_applicable", "configured_since_start": false}),
        ))
        .await
        .unwrap();
    assert!(!ledger.gate().writable());
    // Configured again: reopens.
    ledger
        .apply_mirror_status(status(
            json!({"restore": "not_applicable", "configured_since_start": true}),
        ))
        .await
        .unwrap();
    assert!(ledger.gate().writable());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_in_flight_finish_before_a_close_and_none_lands_after() {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let inv = investigation(&ledger, ALICE, "Race").await;
    let mut tasks = Vec::new();
    for n in 0..64 {
        let (ledger, inv) = (ledger.clone(), inv.clone());
        tasks.push(tokio::spawn(async move {
            ledger
                .append(&operator(ALICE), &inv, Draft::note(format!("note {n}")))
                .await
        }));
    }
    tokio::time::sleep(Duration::from_millis(2)).await;
    ledger.close_gate("test").await;
    let lines = |fixture: &Fixture| -> usize {
        fixture
            .segments(ALICE, &inv)
            .iter()
            .map(|name| {
                std::fs::read_to_string(fixture.inv_dir(ALICE, &inv).join(name))
                    .unwrap()
                    .lines()
                    .count()
            })
            .sum()
    };
    let at_close = lines(&fixture);
    let mut accepted = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(_) => accepted += 1,
            Err(error) => assert_eq!(error.status(), 409, "{error}"),
        }
    }
    assert_eq!(lines(&fixture), at_close, "a write landed after the close");
    // Every accepted write is in the history (1 is the creation event).
    assert_eq!(at_close, accepted + 1);
}

#[tokio::test]
async fn a_volume_cloned_under_another_instance_starts_a_new_epoch() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, ALICE, "Clone").await;
    let epoch = ledger.internal_status().volume_epoch;
    drop(ledger);
    let mut config = fixture.config();
    config.instance_id = "vm-clone".into();
    let clone = Ledger::open(config).await.unwrap();
    // Even "nothing to restore" on the same boot is a new volume here.
    assert!(
        !clone
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );
    clone.open_gate(RestoreSignal::NotApplicable).await.unwrap();
    assert!(clone.internal_status().volume_epoch > epoch);
    let posted = note(&clone, &operator(ALICE), &inv, "on the clone").await;
    assert!(posted.id.starts_with("vm-clone:"));
    assert!(
        posted.epoch > epoch,
        "event IDs cannot repeat the original's"
    );
}

/// A report reader that counts reads.
struct Counting(Arc<AtomicUsize>);

impl ReportReader for Counting {
    fn read(&self, _: &str, _: &str, offset: u64, _: usize) -> Result<ReportChunk, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ReportChunk {
            text: "report".into(),
            offset,
            total: 6,
        })
    }
}

#[tokio::test]
async fn evidence_is_cited_and_read_only_within_the_read_set() {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let home = investigation(&ledger, ALICE, "Home").await;
    let elsewhere = investigation(&ledger, ALICE, "Elsewhere").await;
    let mine = fixture.runs.add_run(Some(ALICE), RunState::Active);
    fixture.runs.file(&mine, &home);
    let theirs = fixture.runs.add_run(Some(ALICE), RunState::Completed);
    fixture.runs.file(&theirs, &elsewhere);
    let unfiled = fixture.runs.add_run(Some(ALICE), RunState::Completed);
    let legacy = fixture.runs.add_run(None, RunState::Completed);
    for run in [&mine, &theirs, &unfiled, &legacy] {
        fixture.runs.add_report(run, "report.md");
    }
    let strix = Caller::run(ALICE, "strix", &mine, &home, [], WriteBudget::new(50)).unwrap();
    let report = |run: &str| {
        let mut reference = Ref::new(RefKind::Report, run);
        reference.name = Some("report.md".into());
        reference
    };
    let mut scan = Ref::new(RefKind::Scan, "scan-1");
    for run in [&theirs, &unfiled, &legacy] {
        scan.run_id = Some((*run).clone());
        for reference in [Ref::run(run.as_str()), report(run), scan.clone()] {
            let error = ledger
                .append(
                    &strix,
                    &home,
                    Draft::note("cite").with_ref(reference.clone()),
                )
                .await
                .unwrap_err();
            assert_eq!(error.status(), 400, "{reference:?}");
        }
    }
    ledger
        .append(&strix, &home, Draft::note("mine").with_ref(report(&mine)))
        .await
        .unwrap();
    // A run's tool calls are filed only in the run's own investigation.
    let call_draft = || {
        Draft::new(EventKind::ToolCall, "")
            .with_source_key(format!("strix:{theirs}:c1"))
            .with_data(json!({"source": "strix", "run_id": theirs, "call_id": "c1", "tool": "terminal", "status": "ok", "content_state": "summarised"}))
    };
    let into_home = Caller::importer(ALICE, "strix", &home).unwrap();
    assert_eq!(
        ledger
            .append(&into_home, &home, call_draft())
            .await
            .unwrap_err()
            .status(),
        400
    );
    let importer = Caller::importer(ALICE, "strix", &elsewhere).unwrap();
    let call = ledger
        .append(&importer, &elsewhere, call_draft())
        .await
        .unwrap();
    // Citing it from another investigation is the operator's alone.
    let tool_ref = Ref::new(RefKind::ToolCall, call.id.clone());
    assert_eq!(
        ledger
            .append(&strix, &home, Draft::note("call").with_ref(tool_ref))
            .await
            .unwrap_err()
            .status(),
        403
    );
    let granted = Caller::run(
        ALICE,
        "strix",
        &mine,
        &home,
        [elsewhere.clone()],
        WriteBudget::new(50),
    )
    .unwrap();
    ledger
        .append(
            &granted,
            &home,
            Draft::note("granted").with_ref(report(&theirs)),
        )
        .await
        .unwrap();
    // The operator may cite an unfiled run, and link an older one.
    let op = operator(ALICE);
    let cited = ledger
        .append(
            &op,
            &home,
            Draft::note("operator").with_ref(report(&unfiled)),
        )
        .await
        .unwrap();
    ledger
        .append(
            &op,
            &home,
            Draft::new(EventKind::RunLinked, "").with_data(json!({"run_id": legacy})),
        )
        .await
        .unwrap();
    // At read: no report bytes of an unfiled run reach the capability.
    let reads = Arc::new(AtomicUsize::new(0));
    let tools = ToolSet::new(ledger.clone(), Arc::new(Counting(reads.clone())));
    let principal =
        Principal::run(ALICE, "strix", &mine, &home, [], true, WriteBudget::new(5)).unwrap();
    let listed = tools
        .call(&principal, "read_event", &json!({"event": cited.id}))
        .await
        .unwrap();
    assert_eq!(listed["reports"], json!([]));
    let refused = tools
        .call(
            &principal,
            "read_event",
            &json!({"event": cited.id, "report": 0}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, 404);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "no report byte was read");
    // Checked at read time: a run cited while home, then filed elsewhere.
    let moved = fixture.runs.add_run(Some(ALICE), RunState::Completed);
    fixture.runs.file(&moved, &home);
    fixture.runs.add_report(&moved, "report.md");
    let before = ledger
        .append(&op, &home, Draft::note("moved").with_ref(report(&moved)))
        .await
        .unwrap();
    tools
        .call(
            &principal,
            "read_event",
            &json!({"event": before.id, "report": 0}),
        )
        .await
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    fixture.runs.file(&moved, &elsewhere);
    assert_eq!(
        tools
            .call(
                &principal,
                "read_event",
                &json!({"event": before.id, "report": 0})
            )
            .await
            .unwrap_err()
            .code,
        404
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let viewer = Viewer::operator(ALICE).unwrap();
    assert!(ledger.run_readable(&viewer, &unfiled) && ledger.run_readable(&viewer, &legacy));
    let agent = Viewer::scoped(ALICE, [home.clone()]).unwrap();
    assert!(!ledger.run_readable(&agent, &unfiled) && !ledger.run_readable(&agent, &theirs));
    assert!(ledger.run_readable(&agent, &mine));
}

#[tokio::test]
async fn attachments_cursors_session_links_and_session_budgets() {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let home = investigation(&ledger, ALICE, "Home").await;
    let bobs = investigation(&ledger, "auth0|bob", "Bob's").await;
    let op = operator(ALICE);
    for (id, lifetime) in [("a1", 3600), ("a2", 3600)] {
        ledger
            .attach(
                &op,
                &home,
                AttachRequest {
                    attachment_id: id.into(),
                    role: dyson_cyber_ledger::AttachedRole::Reviewer,
                    evidence: false,
                    label: Some(format!("{id} label")),
                    lifetime: Duration::from_secs(lifetime),
                },
            )
            .await
            .unwrap();
    }
    ledger.detach(&op, &home, "a2").await.unwrap();
    let viewer = Viewer::operator(ALICE).unwrap();
    let listed = ledger.attachments(&viewer, &home).await.unwrap();
    let states: Vec<(&str, &str, bool)> = listed
        .iter()
        .map(|a| (a.attachment_id.as_str(), a.state.as_str(), a.live))
        .collect();
    assert_eq!(states, [("a1", "live", true), ("a2", "detached", false)]);
    assert_eq!(
        ledger
            .attachments(&Viewer::operator("auth0|bob").unwrap(), &home)
            .await
            .unwrap_err()
            .status(),
        404
    );

    // A session link is idempotent.
    let session = fixture.runs.add_session(Some(ALICE));
    fixture.runs.file_session(&session, &home);
    let first = ledger.link_session(ALICE, &home, &session).await.unwrap();
    let again = ledger.link_session(ALICE, &home, &session).await.unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(first.kind, EventKind::SessionLinked);

    // Capture cursors: only of sources filed where the viewer reads.
    let workspace = fixture.dir.path().join("workspace");
    let root = workspace.join("kb/glitch");
    std::fs::create_dir_all(root.join(&session)).unwrap();
    std::fs::write(
        root.join(&session).join("events.jsonl"),
        "{\"seq\":1,\"type\":\"user\",\"text\":\"hi\"}\n",
    )
    .unwrap();
    let importer = Importer::new(
        ledger.clone(),
        fixture.state_dir().join("cursors.json"),
        ImportLimits::default(),
    );
    let target = ImportTarget {
        user_id: ALICE.into(),
        investigation: home.clone(),
    };
    importer
        .import_session(&target, &root, &session)
        .await
        .unwrap();
    let cursors = importer.cursors_for(&viewer);
    assert_eq!(cursors.len(), 1);
    assert_eq!(
        (cursors[0].source.as_str(), cursors[0].session_id.as_deref()),
        ("glitch", Some(session.as_str()))
    );
    assert_eq!(cursors[0].position["seq"], 1);
    assert!(cursors[0].read_at.is_some());
    assert!(
        importer
            .cursors_for(&Viewer::operator("auth0|bob").unwrap())
            .is_empty()
    );
    assert!(
        importer
            .cursors_for(&Viewer::scoped(ALICE, [bobs.clone()]).unwrap())
            .is_empty()
    );

    // A session's budget counts its earlier writes, across a restart.
    let agent = Caller::parent_agent(ALICE, &session, &home, [], None).unwrap();
    for n in 0..3 {
        note(&ledger, &agent, &home, &format!("agent {n}")).await;
    }
    drop(importer);
    let ledger = Arc::try_unwrap(ledger).ok().expect("one owner");
    drop(ledger);
    let reopened = fixture.open().await;
    let budget = reopened
        .session_budget(ALICE, &home, &session)
        .await
        .unwrap();
    assert_eq!((budget.used(), budget.limit()), (3, 200));
    let same = reopened
        .session_budget(ALICE, &home, &session)
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&budget, &same), "kept for the session's life");
    let limited = Caller::parent_agent(
        ALICE,
        &session,
        &home,
        [],
        Some(WriteBudget::with_used(200, 200)),
    )
    .unwrap();
    assert_eq!(
        reopened
            .append(&limited, &home, Draft::note("over"))
            .await
            .unwrap_err()
            .status(),
        429
    );
}

#[tokio::test]
async fn watermarks_are_cached_by_receipt_and_local_length() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, ALICE, "Mirror").await;
    note(&ledger, &operator(ALICE), &inv, "one").await;
    let segment = fixture.segments(ALICE, &inv).pop().unwrap();
    let file = fixture.inv_dir(ALICE, &inv).join(&segment);
    let bytes = std::fs::read(&file).unwrap();
    let path = format!(
        "kb/ledger/users/{}/investigations/{inv}/{segment}",
        user_key(ALICE)
    );
    let receipts =
        json!({path: {"len": bytes.len(), "sha256": hex::encode(Sha256::digest(&bytes))}});
    ledger
        .apply_mirror_status(status(json!({"receipts": receipts, "restore": "not_applicable", "configured_since_start": true})))
        .await
        .unwrap();
    let viewer = Viewer::operator(ALICE).unwrap();
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        Some(2)
    );
    // Same receipts, same local length: the cached answer, the segment is
    // not read again (a same-length rewrite would otherwise not match).
    let mut tampered = bytes.clone();
    tampered[0] = if tampered[0] == b'{' { b'[' } else { b'{' };
    std::fs::write(&file, &tampered).unwrap();
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        Some(2)
    );
    std::fs::write(&file, &bytes).unwrap();
    // A new append changes the local length: recomputed.
    note(&ledger, &operator(ALICE), &inv, "two").await;
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        Some(2)
    );
    assert_eq!(ledger.mirror_view(&viewer, &inv).await.unwrap().last_seq, 3);
}

#[tokio::test]
async fn a_sessions_calls_and_citations_follow_the_sessions_investigation() {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let home = investigation(&ledger, ALICE, "Home").await;
    let elsewhere = investigation(&ledger, ALICE, "Elsewhere").await;
    let session = fixture.runs.add_session(Some(ALICE));
    fixture.runs.file_session(&session, &elsewhere);
    let unfiled_session = fixture.runs.add_session(Some(ALICE));
    // A session run left unfiled (the ledger was down when it started).
    let session_run =
        fixture
            .runs
            .add_session_run(Some(ALICE), RunState::Completed, Some(&session));
    let call = |session: &str, run: Option<&str>, id: &str| {
        let mut data = json!({"source": "glitch", "session_id": session, "call_id": id, "tool": "start_run", "status": "ok", "content_state": "summarised"});
        if let Some(run) = run {
            data["run_id"] = json!(run);
        }
        Draft::new(EventKind::ToolCall, "")
            .with_source_key(format!("glitch:{session}:{id}"))
            .with_data(data)
    };
    // Filed only in the session's own investigation.
    let into_home = Caller::importer(ALICE, "glitch", &home).unwrap();
    assert_eq!(
        ledger
            .append(&into_home, &home, call(&session, None, "c1"))
            .await
            .unwrap_err()
            .status(),
        400
    );
    let into_elsewhere = Caller::importer(ALICE, "glitch", &elsewhere).unwrap();
    assert_eq!(
        ledger
            .append(
                &into_elsewhere,
                &elsewhere,
                call(&unfiled_session, None, "c1")
            )
            .await
            .unwrap_err()
            .status(),
        400
    );
    // A session's call that started an unfiled run still belongs to it.
    let recorded = ledger
        .append(
            &into_elsewhere,
            &elsewhere,
            call(&session, Some(&session_run), "c2"),
        )
        .await
        .unwrap();
    // A run that can read `elsewhere` may cite the session and its calls;
    // one that cannot gets the same answer as for an unknown session.
    let mine = fixture.runs.add_run(Some(ALICE), RunState::Active);
    fixture.runs.file(&mine, &elsewhere);
    let reader = Caller::run(ALICE, "strix", &mine, &elsewhere, [], WriteBudget::new(50)).unwrap();
    ledger
        .append(
            &reader,
            &elsewhere,
            Draft::note("session")
                .with_ref(Ref::new(RefKind::Session, session.clone()))
                .with_ref(Ref::new(RefKind::ToolCall, recorded.id.clone())),
        )
        .await
        .unwrap();
    let outsider_run = fixture.runs.add_run(Some(ALICE), RunState::Active);
    fixture.runs.file(&outsider_run, &home);
    let outsider = Caller::run(
        ALICE,
        "strix",
        &outsider_run,
        &home,
        [],
        WriteBudget::new(50),
    )
    .unwrap();
    for reference in [
        Ref::new(RefKind::Session, session.clone()),
        Ref::new(RefKind::Session, unfiled_session.clone()),
    ] {
        assert_eq!(
            ledger
                .append(
                    &outsider,
                    &home,
                    Draft::note("x").with_ref(reference.clone())
                )
                .await
                .unwrap_err()
                .status(),
            400,
            "{reference:?}"
        );
    }
    // The operator may still cite any session of theirs.
    ledger
        .append(
            &operator(ALICE),
            &home,
            Draft::note("op").with_ref(Ref::new(RefKind::Session, unfiled_session)),
        )
        .await
        .unwrap();
}
