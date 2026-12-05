//! Store, chain, gate and recovery: the record half of acceptance step 1,
//! plus the mirror-facing cases the ledger core owns.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use dyson_cyber_ledger::{
    Caller, Draft, Event, EventKind, Gate, LedgerError, Limits, QuotaScope, Ref, RestoreSignal,
    RunState, Viewer, WriteBudget, user_key,
};
use serde_json::json;
use sha2::{Digest, Sha256};

const USER: &str = "auth0|alice";

async fn all_events(ledger: &dyson_cyber_ledger::Ledger, inv: &str) -> Vec<Event> {
    let viewer = Viewer::operator(USER).unwrap();
    let mut events = Vec::new();
    loop {
        let after = events.last().map_or(0, |event: &Event| event.seq);
        let page = ledger.events_after(&viewer, inv, after, 200).await.unwrap();
        if page.is_empty() {
            return events;
        }
        events.extend(page);
    }
}

/// Check the chain straight from the segment files.
fn check_chain(fixture: &Fixture, inv: &str) -> Vec<Event> {
    let mut prev = hex::encode(Sha256::digest(inv.as_bytes()));
    let mut events = Vec::new();
    for name in fixture.segments(USER, inv) {
        let text = std::fs::read_to_string(fixture.inv_dir(USER, inv).join(&name)).unwrap();
        assert!(
            text.is_empty() || text.ends_with('\n'),
            "{name} ends mid-line"
        );
        for line in text.lines() {
            let event: Event = serde_json::from_str(line).unwrap();
            assert_eq!(event.prev, prev, "chain at seq {}", event.seq);
            prev = hex::encode(Sha256::digest(line.as_bytes()));
            events.push(event);
        }
    }
    events
}

#[tokio::test]
async fn concurrent_appends_give_dense_seq_and_a_valid_chain() {
    let fixture = Fixture::with_limits(Limits {
        segment_bytes: 4 * 1024,
        ..Limits::default()
    });
    let ledger = Arc::new(fixture.open().await);
    let inv = investigation(&ledger, USER, "Concurrent").await;
    let mut tasks = Vec::new();
    for task in 0..16 {
        let ledger = ledger.clone();
        let inv = inv.clone();
        tasks.push(tokio::spawn(async move {
            let caller = operator(USER);
            for n in 0..10 {
                note(&ledger, &caller, &inv, &format!("task {task} note {n}")).await;
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let events = all_events(&ledger, &inv).await;
    assert_eq!(events.len(), 161);
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq, index as u64 + 1);
        assert_eq!(event.id, format!("vm-test:{inv}:1:{}", event.seq));
    }
    let on_disk = check_chain(&fixture, &inv);
    assert_eq!(on_disk, events);
    assert!(fixture.segments(USER, &inv).len() > 1, "rotated");
    drop(ledger);
    let reopened = fixture.open().await;
    let view = reopened
        .investigation(&Viewer::operator(USER).unwrap(), &inv)
        .await
        .unwrap();
    assert!(view.integrity.orphans.is_empty() && view.integrity.torn.is_empty());
    assert_eq!(view.last_seq, 161);
}

#[tokio::test]
async fn segments_rotate_by_new_file_and_never_change_once_closed() {
    let fixture = Fixture::with_limits(Limits {
        segment_bytes: 700,
        ..Limits::default()
    });
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Rotation").await;
    let caller = operator(USER);
    let mut closed: Vec<(String, Vec<u8>)> = Vec::new();
    let mut last_mtime = None;
    for n in 0..20 {
        note(&ledger, &caller, &inv, &format!("note {n}")).await;
        let segments = fixture.segments(USER, &inv);
        let active = segments.last().unwrap();
        let mtime = std::fs::metadata(fixture.inv_dir(USER, &inv).join(active))
            .unwrap()
            .modified()
            .unwrap();
        if let Some((name, previous)) = &last_mtime
            && name == active
        {
            assert!(mtime > *previous, "mtime moves strictly forward");
        }
        last_mtime = Some((active.clone(), mtime));
        for name in &segments[..segments.len() - 1] {
            let bytes = std::fs::read(fixture.inv_dir(USER, &inv).join(name)).unwrap();
            match closed.iter().find(|(closed, _)| closed == name) {
                Some((_, before)) => assert_eq!(&bytes, before, "{name} changed after closing"),
                None => closed.push((name.clone(), bytes)),
            }
        }
    }
    assert!(closed.len() >= 3);
    for (name, bytes) in &closed {
        assert!(bytes.len() >= 700, "{name} rotated early");
        assert!(name.starts_with("events-1-"));
    }
    // Temporary files are dot-prefixed; none is left behind.
    for entry in std::fs::read_dir(fixture.inv_dir(USER, &inv))
        .unwrap()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            name == "manifest.json" || name.starts_with("events-"),
            "{name}"
        );
    }
    check_chain(&fixture, &inv);
}

#[tokio::test]
async fn a_torn_line_is_ignored_with_a_recovery_event_and_never_truncated() {
    let fixture = Fixture::new();
    let inv;
    {
        let ledger = fixture.open().await;
        inv = investigation(&ledger, USER, "Torn").await;
        for n in 0..3 {
            note(&ledger, &operator(USER), &inv, &format!("note {n}")).await;
        }
    }
    // Kill during append: half a line, no newline.
    let segment = fixture.segments(USER, &inv).pop().unwrap();
    let path = fixture.inv_dir(USER, &inv).join(&segment);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(br#"{"schema":1,"id":"vm-test:"#);
    std::fs::write(&path, &bytes).unwrap();
    let torn_len = bytes.len();

    let ledger = fixture.open_closed().await;
    // Same volume: the epoch token matches and nothing was replayed.
    let gate = ledger
        .open_gate(RestoreSignal::NotApplicable)
        .await
        .unwrap();
    assert_eq!(
        gate,
        Gate::Writable {
            epoch: 1,
            same_volume: true
        }
    );
    let events = all_events(&ledger, &inv).await;
    let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, [1, 2, 3, 4, 5], "nothing renumbered");
    let recovery = events.last().unwrap();
    assert_eq!(recovery.kind, EventKind::Recovery);
    assert_eq!(recovery.data["torn"], json!([segment]));
    assert_eq!(
        std::fs::read(&path).unwrap().len(),
        torn_len,
        "not truncated"
    );
    note(&ledger, &operator(USER), &inv, "after the tear").await;
    assert_eq!(
        std::fs::read(&path).unwrap().len(),
        torn_len,
        "never appended after a torn tail"
    );
    let segments = fixture.segments(USER, &inv);
    assert_eq!(segments.len(), 2);
    drop(ledger);

    // The tear is reported once.
    let ledger = fixture.open().await;
    let events = all_events(&ledger, &inv).await;
    assert_eq!(events.len(), 6);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::Recovery)
            .count(),
        1
    );
}

#[tokio::test]
async fn an_edited_byte_breaks_the_chain_orphans_the_rest_and_stays_writable() {
    let fixture = Fixture::with_limits(Limits {
        segment_bytes: 600,
        ..Limits::default()
    });
    let inv;
    {
        let ledger = fixture.open().await;
        inv = investigation(&ledger, USER, "Tamper").await;
        for n in 0..12 {
            note(
                &ledger,
                &operator(USER),
                &inv,
                &format!("observation number {n:02}"),
            )
            .await;
        }
    }
    let segments = fixture.segments(USER, &inv);
    assert!(segments.len() >= 4, "{segments:?}");
    let sizes: Vec<u64> = segments
        .iter()
        .map(|name| {
            std::fs::metadata(fixture.inv_dir(USER, &inv).join(name))
                .unwrap()
                .len()
        })
        .collect();
    // Edit one byte in the first line of the second (closed) segment.
    let second = fixture.inv_dir(USER, &inv).join(&segments[1]);
    let text = std::fs::read_to_string(&second).unwrap();
    let first_line = text.lines().next().unwrap();
    let edited_event: Event = serde_json::from_str(first_line).unwrap();
    let edited = text.replacen("observation number", "observation numbeR", 1);
    assert_ne!(edited, text);
    std::fs::write(&second, edited).unwrap();

    let ledger = fixture.open_closed().await;
    assert!(
        ledger
            .open_gate(RestoreSignal::NotApplicable)
            .await
            .unwrap()
            .writable()
    );
    let viewer = Viewer::operator(USER).unwrap();
    let view = ledger.investigation(&viewer, &inv).await.unwrap();
    assert!(!view.integrity.orphans.is_empty(), "the break is reported");
    let first_orphan = &view.integrity.orphans[0];
    assert_eq!(first_orphan.segment, segments[1]);
    assert_eq!(first_orphan.first_seq, Some(edited_event.seq + 1));
    // Every later segment is orphaned and left in place.
    for later in &segments[2..] {
        assert!(
            view.integrity.orphans.iter().any(|o| &o.segment == later),
            "{later}"
        );
    }
    for (name, size) in segments.iter().zip(&sizes).skip(2) {
        assert_eq!(
            std::fs::metadata(fixture.inv_dir(USER, &inv).join(name))
                .unwrap()
                .len(),
            *size
        );
    }
    // History is the verified prefix; recovery continues it in a new epoch.
    let events = all_events(&ledger, &inv).await;
    let recovery = events.last().unwrap();
    assert_eq!(recovery.kind, EventKind::Recovery);
    assert_eq!(recovery.seq, edited_event.seq + 1);
    assert_eq!(recovery.epoch, 2);
    assert_eq!(recovery.data["last_good_seq"], edited_event.seq);
    let next = note(&ledger, &operator(USER), &inv, "still writable").await;
    assert_eq!(next.epoch, 2);
    assert_eq!(next.seq, recovery.seq + 1);
    // Orphaned IDs are never reused.
    let orphan_ids: Vec<String> = (edited_event.seq + 1..=13)
        .map(|seq| format!("vm-test:{inv}:1:{seq}"))
        .collect();
    assert!(!orphan_ids.contains(&next.id) && !orphan_ids.contains(&recovery.id));
    drop(ledger);

    // A restart resumes after the orphans without a second recovery.
    let ledger = fixture.open().await;
    let again = all_events(&ledger, &inv).await;
    assert_eq!(again.last().unwrap().id, next.id);
    assert_eq!(
        again
            .iter()
            .filter(|e| e.kind == EventKind::Recovery)
            .count(),
        1
    );
    note(&ledger, &operator(USER), &inv, "and again").await;
}

#[tokio::test]
async fn a_retried_post_with_the_same_idempotency_key_returns_one_event() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Retry").await;
    let run = fixture.runs.add_run(Some(USER), RunState::Active);
    let budget = WriteBudget::new(10);
    let strix = Caller::run(USER, "strix", &run, &inv, [], budget.clone()).unwrap();
    let draft = Draft::note("first try").with_idempotency_key("call-7");
    let first = ledger.append(&strix, &inv, draft.clone()).await.unwrap();
    let retry = ledger
        .append(
            &strix,
            &inv,
            Draft::note("second try, different text").with_idempotency_key("call-7"),
        )
        .await
        .unwrap();
    assert_eq!(first, retry);
    assert_eq!(budget.used(), 1, "a retry is not charged");
    // Unique per actor: the operator's same key is a different event.
    let other = ledger.append(&operator(USER), &inv, draft).await.unwrap();
    assert_ne!(other.id, first.id);
    assert_eq!(all_events(&ledger, &inv).await.len(), 3);
    // Still one after a restart and an index rebuild.
    drop(ledger);
    fixture.remove_index();
    let ledger = fixture.open().await;
    let again = ledger
        .append(
            &strix,
            &inv,
            Draft::note("third").with_idempotency_key("call-7"),
        )
        .await
        .unwrap();
    assert_eq!(again, first);
}

#[tokio::test]
async fn imports_are_exactly_once_by_source_key() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Import").await;
    let run = fixture.runs.add_run(Some(USER), RunState::Completed);
    fixture.runs.file(&run, &inv);
    let importer = Caller::importer(USER, "strix", &inv).unwrap();
    let call = |n: u32| {
        Draft::new(EventKind::ToolCall, "")
            .with_source_key(format!("strix:{run}:call-{n}"))
            .with_data(json!({
                "source": "strix", "run_id": run, "call_id": format!("call-{n}"), "tool": "http_request",
                "status": "ok", "arguments": {"url": "https://shop.example.com/"},
                "result_excerpt": "HTTP/1.1 200 OK", "content_state": "summarised",
            }))
    };
    let first = ledger
        .append_batch(&importer, &inv, vec![call(1), call(2)])
        .await
        .unwrap();
    let again = ledger
        .append_batch(&importer, &inv, vec![call(1), call(2), call(3)])
        .await
        .unwrap();
    assert_eq!(&again[..2], &first[..]);
    assert_eq!(again[2].seq, first[1].seq + 1);
    assert_eq!(again[2].taint, dyson_cyber_ledger::Taint::Tool);
    // Re-importing from zero after losing the index adds nothing.
    drop(ledger);
    fixture.remove_index();
    let ledger = fixture.open().await;
    let replay = ledger
        .append_batch(&importer, &inv, vec![call(1), call(2), call(3)])
        .await
        .unwrap();
    assert_eq!(replay, again);
    assert_eq!(all_events(&ledger, &inv).await.len(), 4);
    // Only the importer sets a source key.
    let error = ledger
        .append(&operator(USER), &inv, Draft::note("x").with_source_key("k"))
        .await
        .unwrap_err();
    assert_eq!(error.status(), 403);
}

#[tokio::test]
async fn the_gate_opens_only_on_the_token_or_a_restore_signal() {
    let fixture = Fixture::new();
    let ledger = fixture.open_closed().await;
    assert!(!ledger.gate().writable());
    let error = ledger
        .create_investigation(
            &operator(USER),
            dyson_cyber_ledger::NewInvestigation::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, LedgerError::ReadOnly(_)));
    assert_eq!(error.status(), 409);
    // A new volume waits for the sidecar.
    assert!(
        !ledger
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );
    assert!(!ledger.gate().writable());
    let gate = ledger
        .open_gate(RestoreSignal::NotApplicable)
        .await
        .unwrap();
    assert_eq!(
        gate,
        Gate::Writable {
            epoch: 1,
            same_volume: false
        }
    );
    let inv = investigation(&ledger, USER, "Gate").await;
    drop(ledger);

    // A Glitch restart in the same boot: the token alone opens it.
    let ledger = fixture.open_closed().await;
    assert_eq!(
        ledger.open_gate(RestoreSignal::Pending).await.unwrap(),
        Gate::Writable {
            epoch: 1,
            same_volume: true
        }
    );
    drop(ledger);

    // Token gone: a new volume. The operator's override is recorded.
    std::fs::remove_file(fixture.state_dir().join("epoch")).unwrap();
    let ledger = fixture.open_closed().await;
    assert!(
        !ledger
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );
    let viewer = Viewer::operator(USER).unwrap();
    // Reads work while read-only.
    assert_eq!(all_events(&ledger, &inv).await.len(), 1);
    assert!(matches!(
        ledger
            .append(&operator(USER), &inv, Draft::note("too early"))
            .await,
        Err(LedgerError::ReadOnly(_))
    ));
    let gate = ledger
        .open_gate(RestoreSignal::OperatorOverride {
            user_id: USER.into(),
        })
        .await
        .unwrap();
    assert_eq!(
        gate,
        Gate::Writable {
            epoch: 2,
            same_volume: false
        }
    );
    let events = ledger.events_after(&viewer, &inv, 0, 200).await.unwrap();
    let recovery = events.last().unwrap();
    assert_eq!(recovery.kind, EventKind::Recovery);
    assert_eq!(recovery.data["restore"], "operator_override");
    assert_eq!(recovery.data["override_by"], USER);
    assert_eq!(recovery.epoch, 2);
    assert_eq!(recovery.taint, dyson_cyber_ledger::Taint::System);
}

#[tokio::test]
async fn event_ids_after_a_lost_tail_differ_from_the_lost_ones() {
    let fixture = Fixture::new();
    let inv;
    let mirrored;
    let lost: Vec<Event>;
    let segment;
    {
        let ledger = fixture.open().await;
        inv = investigation(&ledger, USER, "Lost tail").await;
        for n in 0..3 {
            note(&ledger, &operator(USER), &inv, &format!("kept {n}")).await;
        }
        segment = fixture.segments(USER, &inv).pop().unwrap();
        mirrored = std::fs::read(fixture.inv_dir(USER, &inv).join(&segment)).unwrap();
        lost = vec![
            note(&ledger, &operator(USER), &inv, "lost 1").await,
            note(&ledger, &operator(USER), &inv, "lost 2").await,
        ];
    }
    // The VM is replaced: replay writes the mirrored (shorter) copy onto a
    // fresh volume with no hidden state.
    std::fs::write(fixture.inv_dir(USER, &inv).join(&segment), &mirrored).unwrap();
    std::fs::remove_dir_all(fixture.state_dir()).unwrap();
    let ledger = fixture.open_closed().await;
    assert!(
        !ledger
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );
    assert!(
        ledger
            .open_gate(RestoreSignal::Complete {
                restore_id: "replay-1".into()
            })
            .await
            .unwrap()
            .writable()
    );
    let fresh = [
        note(&ledger, &operator(USER), &inv, "new 1").await,
        note(&ledger, &operator(USER), &inv, "new 2").await,
    ];
    let events = all_events(&ledger, &inv).await;
    let recovery = &events[4];
    assert_eq!(recovery.kind, EventKind::Recovery);
    assert_eq!(recovery.data["restore"], "complete");
    assert_eq!(recovery.data["events_after_last_receipt_may_be_lost"], true);
    assert_eq!(
        recovery.seq, lost[0].seq,
        "seq continues from the last good one"
    );
    for new in fresh.iter().chain([recovery]) {
        assert_eq!(new.epoch, 2);
        assert!(lost.iter().all(|old| old.id != new.id), "{} reused", new.id);
    }
    check_chain(&fixture, &inv);
}

#[tokio::test]
async fn a_refused_upload_closes_the_segment_and_records_recovery() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Diverged").await;
    note(&ledger, &operator(USER), &inv, "before").await;
    let refused = fixture.segments(USER, &inv).pop().unwrap();
    let path = fixture.inv_dir(USER, &inv).join(&refused);
    let size = std::fs::metadata(&path).unwrap().len();
    let relative = format!("users/{}/investigations/{inv}/{refused}", user_key(USER));
    let recovery = ledger.upload_refused(&relative).await.unwrap().unwrap();
    assert_eq!(recovery.kind, EventKind::Recovery);
    assert_eq!(recovery.data["reason"], "upload_refused");
    assert_eq!(recovery.data["segment"], refused.as_str());
    assert!(
        ledger.upload_refused(&relative).await.unwrap().is_none(),
        "recorded once"
    );
    note(&ledger, &operator(USER), &inv, "after").await;
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        size,
        "closed for good"
    );
    assert_eq!(fixture.segments(USER, &inv).len(), 2);
    let viewer = Viewer::operator(USER).unwrap();
    assert_eq!(
        ledger
            .investigation(&viewer, &inv)
            .await
            .unwrap()
            .integrity
            .refused,
        std::slice::from_ref(&refused)
    );
    // Another user's key, or a path outside the ledger, is not found.
    let wrong = format!(
        "users/{}/investigations/{inv}/{refused}",
        user_key("mallory")
    );
    assert!(matches!(
        ledger.upload_refused(&wrong).await,
        Err(LedgerError::NotFound)
    ));
    drop(ledger);
    // Not reused after a restart either.
    let ledger = fixture.open().await;
    note(&ledger, &operator(USER), &inv, "later").await;
    assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
    assert!(ledger.upload_refused(&relative).await.unwrap().is_none());
}

#[tokio::test]
async fn limits_map_to_distinct_errors() {
    let fixture = Fixture::with_limits(Limits {
        investigation_bytes: 8 * 1024,
        root_bytes: 64 * 1024,
        reserve_bytes: 4 * 1024,
        ..Limits::default()
    });
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Limits").await;
    let op = operator(USER);
    let big = ledger
        .append(&op, &inv, Draft::note("x".repeat(8 * 1024 + 1)))
        .await
        .unwrap_err();
    assert_eq!(big.status(), 413);
    let line = ledger
        .append(&op, &inv, Draft::note("\"".repeat(8 * 1024)))
        .await
        .unwrap_err();
    assert!(matches!(line, LedgerError::TooLarge(_)), "{line}");
    let run = fixture.runs.add_run(Some(USER), RunState::Active);
    let mut refs = Draft::note("many refs");
    refs.refs = vec![Ref::run(run.clone()); 17];
    assert_eq!(
        ledger.append(&op, &inv, refs).await.unwrap_err().status(),
        413
    );

    let budget = WriteBudget::new(2);
    let strix = Caller::run(USER, "strix", &run, &inv, [], budget).unwrap();
    note(&ledger, &strix, &inv, "one").await;
    note(&ledger, &strix, &inv, "two").await;
    let spent = ledger
        .append(&strix, &inv, Draft::note("three"))
        .await
        .unwrap_err();
    assert!(matches!(spent, LedgerError::BudgetExhausted));
    assert_eq!(spent.status(), 429);

    let importer = Caller::importer(USER, "mantis", &inv).unwrap();
    let error = loop {
        match ledger
            .append(&op, &inv, Draft::note("y".repeat(1000)))
            .await
        {
            Ok(_) => {}
            Err(error) => break error,
        }
    };
    assert!(matches!(
        error,
        LedgerError::QuotaExceeded(QuotaScope::Investigation)
    ));
    assert_eq!(error.status(), 507);
    // An importer at the limit leaves one capture_gap, from the reserve.
    let refused = ledger
        .append(&importer, &inv, Draft::note("i".repeat(1000)))
        .await
        .unwrap_err();
    assert_eq!(refused.status(), 507);
    let again = ledger
        .append(&importer, &inv, Draft::note("j".repeat(1000)))
        .await;
    assert!(again.is_err());
    let viewer = Viewer::operator(USER).unwrap();
    let events = ledger.events_after(&viewer, &inv, 0, 200).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::CaptureGap)
            .count(),
        1
    );
    assert_eq!(events.last().unwrap().kind, EventKind::CaptureGap);
}

#[tokio::test]
async fn the_vm_quota_is_its_own_error() {
    let fixture = Fixture::with_limits(Limits {
        root_bytes: 6 * 1024,
        reserve_bytes: 1024,
        ..Limits::default()
    });
    let ledger = fixture.open().await;
    let first = investigation(&ledger, USER, "One").await;
    let second = investigation(&ledger, USER, "Two").await;
    let op = operator(USER);
    let error = 'fill: loop {
        for inv in [&first, &second] {
            if let Err(error) = ledger.append(&op, inv, Draft::note("z".repeat(1000))).await {
                break 'fill error;
            }
        }
    };
    assert_root(error);
}

fn assert_root(error: LedgerError) {
    assert!(
        matches!(error, LedgerError::QuotaExceeded(QuotaScope::Root)),
        "{error:?}"
    );
    assert_eq!(error.status(), 507);
}

#[tokio::test]
async fn long_polls_wake_on_append_and_time_out_empty() {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let inv = investigation(&ledger, USER, "Poll").await;
    let viewer = Viewer::operator(USER).unwrap();
    let empty = ledger
        .wait_events(&viewer, &inv, 1, 50, Duration::from_millis(50))
        .await
        .unwrap();
    assert!(empty.is_empty());
    let waiter = {
        let ledger = ledger.clone();
        let inv = inv.clone();
        let viewer = viewer.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let events = ledger
                .wait_events(&viewer, &inv, 1, 50, Duration::from_secs(10))
                .await
                .unwrap();
            (events, started.elapsed())
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    note(&ledger, &operator(USER), &inv, "wake up").await;
    let (events, waited) = waiter.await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].body, "wake up");
    assert!(waited < Duration::from_secs(5));
}

#[tokio::test]
async fn threads_and_replies() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Threads").await;
    let op = operator(USER);
    let question = ledger
        .append(
            &op,
            &inv,
            Draft::new(EventKind::Question, "Which account sees the admin page?")
                .with_data(json!({"to": "strix"})),
        )
        .await
        .unwrap();
    assert_eq!(question.thread_id, question.id);
    let reply = ledger
        .append(
            &op,
            &inv,
            Draft::new(EventKind::Reply, "Account B").in_thread(&question.id),
        )
        .await
        .unwrap();
    let nested = ledger
        .append(
            &op,
            &inv,
            Draft::new(EventKind::Reply, "Confirmed").in_thread(&reply.id),
        )
        .await
        .unwrap();
    assert_eq!(nested.thread_id, question.id);
    assert!(matches!(
        ledger
            .append(&op, &inv, Draft::new(EventKind::Reply, "orphan"))
            .await,
        Err(LedgerError::Invalid(_))
    ));
    let viewer = Viewer::operator(USER).unwrap();
    let thread = ledger
        .thread(&viewer, &inv, &question.id, 0, 20)
        .await
        .unwrap();
    assert_eq!(
        thread.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        [question.id.as_str(), reply.id.as_str(), nested.id.as_str()]
    );
    assert!(matches!(
        ledger.thread(&viewer, &inv, &reply.id, 0, 20).await,
        Err(LedgerError::NotFound)
    ));
    // Refs are resolved: an unknown run or event is refused.
    let unknown = ledger
        .append(
            &op,
            &inv,
            Draft::note("x").with_ref(Ref::run("f".repeat(32))),
        )
        .await
        .unwrap_err();
    assert_eq!(unknown.status(), 400);
    let report_run = fixture.runs.add_run(Some(USER), RunState::Completed);
    fixture.runs.add_report(&report_run, "report.md");
    let mut report = Ref::new(dyson_cyber_ledger::RefKind::Report, report_run.clone());
    report.name = Some("report.md".into());
    ledger
        .append(
            &op,
            &inv,
            Draft::note("see the report").with_ref(report.clone()),
        )
        .await
        .unwrap();
    report.name = Some("../run.json".into());
    assert!(
        ledger
            .append(&op, &inv, Draft::note("x").with_ref(report))
            .await
            .is_err()
    );
    // Recovery is the ledger's alone.
    assert_eq!(
        ledger
            .append(&op, &inv, Draft::new(EventKind::Recovery, "fake"))
            .await
            .unwrap_err()
            .status(),
        403
    );
}

#[tokio::test]
async fn a_deleted_investigation_stays_deleted() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Doomed").await;
    note(&ledger, &operator(USER), &inv, "soon gone").await;
    let run = fixture.runs.add_run(Some(USER), RunState::Active);
    let strix = Caller::run(USER, "strix", &run, &inv, [], WriteBudget::new(5)).unwrap();
    assert_eq!(
        ledger
            .delete_investigation(&strix, &inv)
            .await
            .unwrap_err()
            .status(),
        403
    );
    ledger
        .delete_investigation(&operator(USER), &inv)
        .await
        .unwrap();
    let viewer = Viewer::operator(USER).unwrap();
    assert!(matches!(
        ledger.investigation(&viewer, &inv).await,
        Err(LedgerError::NotFound)
    ));
    assert!(
        ledger
            .list_investigations(&viewer)
            .await
            .unwrap()
            .is_empty()
    );
    let search = ledger
        .search(&viewer, &dyson_cyber_ledger::SearchQuery::new("soon"))
        .await
        .unwrap();
    assert!(search.text_mentions.hits.is_empty());
    assert_eq!(ledger.internal_pending_purges(), std::slice::from_ref(&inv));
    ledger.purge(&inv).await.unwrap();
    assert!(fixture.segments(USER, &inv).is_empty());
    assert!(ledger.internal_pending_purges().is_empty());
    let manifest =
        std::fs::read_to_string(fixture.inv_dir(USER, &inv).join("manifest.json")).unwrap();
    assert!(manifest.contains("deleted_at"));
    drop(ledger);
    // Replay restores a segment; the manifest still says deleted.
    std::fs::remove_dir_all(fixture.state_dir()).unwrap();
    std::fs::write(
        fixture.inv_dir(USER, &inv).join("events-1-000001.jsonl"),
        b"",
    )
    .unwrap();
    let ledger = fixture.open_closed().await;
    assert!(
        ledger
            .open_gate(RestoreSignal::Complete {
                restore_id: "replay-1".into()
            })
            .await
            .unwrap()
            .writable()
    );
    assert!(matches!(
        ledger.investigation(&viewer, &inv).await,
        Err(LedgerError::NotFound)
    ));
    assert_eq!(ledger.internal_pending_purges(), std::slice::from_ref(&inv));
}
