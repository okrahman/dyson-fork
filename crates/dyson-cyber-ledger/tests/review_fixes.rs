//! Regression tests for the independent review of package A.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use common::*;
use dyson_cyber_ledger::{
    Caller, Draft, EventKind, Gate, LedgerError, Ref, RestoreSignal, RunState, SearchQuery,
    TargetType, Viewer, WriteBudget,
};
use serde_json::json;

const ALICE: &str = "auth0|alice";
const BOB: &str = "auth0|bob";

/// Review 1: a snapshot restored with its epoch token must not look like
/// an ordinary restart.
#[tokio::test]
async fn a_restored_token_does_not_skip_the_epoch_bump() {
    let fixture = Fixture::new();
    let inv;
    {
        let ledger = fixture.open_closed().await;
        // First boot after a replay.
        ledger
            .open_gate(RestoreSignal::Complete {
                restore_id: "replay-7".into(),
            })
            .await
            .unwrap();
        inv = investigation(&ledger, ALICE, "Snapshot").await;
        note(&ledger, &operator(ALICE), &inv, "before the snapshot").await;
    }
    // The snapshot (files and token) is restored onto a new VM: a new
    // boot, and the sidecar still shows the snapshot's old status until
    // Swarm configures it, so the mirror mapping yields Pending.
    fixture.reboot("boot-2");
    let old = dyson_cyber_ledger::MirrorStatus::parse(&json!({
        "restore": "complete", "restore_id": "replay-7", "configured_since_start": false,
    }));
    assert_eq!(old.restore_signal(), RestoreSignal::Pending);
    let ledger = fixture.open_closed().await;
    assert!(
        !ledger
            .open_gate(old.restore_signal())
            .await
            .unwrap()
            .writable()
    );
    // Swarm's replay starts: still pending.
    let replaying = dyson_cyber_ledger::MirrorStatus::parse(&json!({
        "restore": "pending", "restore_id": null, "configured_since_start": true,
    }));
    assert!(
        !ledger
            .open_gate(replaying.restore_signal())
            .await
            .unwrap()
            .writable()
    );
    // The replay completes with a new restore_id: a new volume.
    let done = dyson_cyber_ledger::MirrorStatus::parse(&json!({
        "restore": "complete", "restore_id": "replay-8", "configured_since_start": true,
    }));
    assert_eq!(
        ledger.open_gate(done.restore_signal()).await.unwrap(),
        Gate::Writable {
            epoch: 2,
            same_volume: false
        }
    );
    let after = note(&ledger, &operator(ALICE), &inv, "after the replay").await;
    assert_eq!(after.epoch, 2);
    drop(ledger);
    // A plain Glitch restart in the same boot opens at once.
    let ledger = fixture.open_closed().await;
    assert_eq!(
        ledger.open_gate(RestoreSignal::Pending).await.unwrap(),
        Gate::Writable {
            epoch: 2,
            same_volume: true
        }
    );
    drop(ledger);
    // A VM reboot on the same volume with no replay: configured,
    // not_applicable (or the same restore_id): no epoch bump.
    fixture.reboot("boot-3");
    let ledger = fixture.open_closed().await;
    assert!(
        !ledger
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );
    assert_eq!(
        ledger
            .open_gate(RestoreSignal::NotApplicable)
            .await
            .unwrap(),
        Gate::Writable {
            epoch: 2,
            same_volume: true
        }
    );
    drop(ledger);
    fixture.reboot("boot-4");
    let ledger = fixture.open_closed().await;
    assert_eq!(
        ledger
            .open_gate(RestoreSignal::Complete {
                restore_id: "replay-8".into()
            })
            .await
            .unwrap(),
        Gate::Writable {
            epoch: 2,
            same_volume: true
        }
    );
    drop(ledger);
    // A different replay is a new volume again.
    fixture.reboot("boot-5");
    let ledger = fixture.open_closed().await;
    assert_eq!(
        ledger
            .open_gate(RestoreSignal::Complete {
                restore_id: "replay-9".into()
            })
            .await
            .unwrap(),
        Gate::Writable {
            epoch: 3,
            same_volume: false
        }
    );
}

/// Review 2: the token is written only after every recovery event; a
/// failure in between redoes the recovery on the next start.
#[tokio::test]
async fn a_failed_recovery_leaves_no_token_and_is_redone() {
    let fixture = Fixture::new();
    let inv;
    {
        let ledger = fixture.open().await;
        inv = investigation(&ledger, ALICE, "Crash").await;
        note(&ledger, &operator(ALICE), &inv, "one").await;
    }
    std::fs::remove_file(fixture.state_dir().join("epoch")).unwrap();
    // The recovery cannot create its new segment.
    let dir = fixture.inv_dir(ALICE, &inv);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let ledger = fixture.open_closed().await;
    let failed = ledger.open_gate(RestoreSignal::NotApplicable).await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(failed.is_err());
    assert!(
        !fixture.state_dir().join("epoch").exists(),
        "no token before recovery"
    );
    assert!(!ledger.gate().writable());
    drop(ledger);
    let ledger = fixture.open_closed().await;
    assert!(
        ledger
            .open_gate(RestoreSignal::NotApplicable)
            .await
            .unwrap()
            .writable()
    );
    let events = ledger
        .events_after(&Viewer::operator(ALICE).unwrap(), &inv, 0, 50)
        .await
        .unwrap();
    assert_eq!(events.last().unwrap().kind, EventKind::Recovery);
    assert!(fixture.state_dir().join("epoch").exists());
}

/// Review 3: an override names its user only in that user's investigations.
#[tokio::test]
async fn an_override_names_the_user_only_to_that_user() {
    let fixture = Fixture::new();
    let (alices, bobs);
    {
        let ledger = fixture.open().await;
        alices = investigation(&ledger, ALICE, "Alice").await;
        bobs = investigation(&ledger, BOB, "Bob").await;
    }
    std::fs::remove_file(fixture.state_dir().join("epoch")).unwrap();
    let ledger = fixture.open_closed().await;
    ledger
        .open_gate(RestoreSignal::OperatorOverride {
            user_id: ALICE.into(),
        })
        .await
        .unwrap();
    let last = |user: &str, inv: &str| {
        let ledger = &ledger;
        let viewer = Viewer::operator(user).unwrap();
        let inv = inv.to_owned();
        async move {
            ledger
                .events_after(&viewer, &inv, 0, 50)
                .await
                .unwrap()
                .pop()
                .unwrap()
        }
    };
    let alice_recovery = last(ALICE, &alices).await;
    assert_eq!(alice_recovery.data["override_by"], ALICE);
    let bob_recovery = last(BOB, &bobs).await;
    assert_eq!(bob_recovery.kind, EventKind::Recovery);
    let text = serde_json::to_string(&bob_recovery).unwrap();
    assert!(!text.contains(ALICE), "{text}");
    assert_eq!(bob_recovery.data["restore"], "operator_override");
}

/// Review 4: no squatting another run's finding keys.
#[tokio::test]
async fn runs_and_sessions_create_findings_only_for_their_own_runs() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, ALICE, "Keys").await;
    let session = fixture.runs.add_session(Some(ALICE));
    let mine = fixture.runs.add_run(Some(ALICE), RunState::Active);
    let other = fixture.runs.add_run(Some(ALICE), RunState::Findings);
    let session_run = fixture
        .runs
        .add_session_run(Some(ALICE), RunState::Findings, Some(&session));
    for run in [&mine, &other, &session_run] {
        fixture.runs.file(run, &inv);
    }
    let create = |run: &str| {
        Draft::new(EventKind::FindingCreated, "")
            .with_data(json!({"run_id": run, "native_id": "1", "title": "t"}))
    };
    let strix = Caller::run(ALICE, "strix", &mine, &inv, [], WriteBudget::new(10)).unwrap();
    assert_eq!(
        ledger
            .append(&strix, &inv, create(&other))
            .await
            .unwrap_err()
            .status(),
        403
    );
    ledger.append(&strix, &inv, create(&mine)).await.unwrap();
    let agent = Caller::parent_agent(ALICE, &session, &inv, [], None).unwrap();
    assert_eq!(
        ledger
            .append(&agent, &inv, create(&other))
            .await
            .unwrap_err()
            .status(),
        403
    );
    ledger
        .append(&agent, &inv, create(&session_run))
        .await
        .unwrap();
    // The operator and the importer are not limited within the user.
    ledger
        .append(&operator(ALICE), &inv, create(&other))
        .await
        .unwrap();
}

/// Review 5: confirming takes the version only from the confirmation.
#[tokio::test]
async fn a_confirmed_relation_keeps_only_the_confirmations_version() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, ALICE, "Versions").await;
    let site = target(&ledger, ALICE, &inv, TargetType::Site, "shop.example.com").await;
    let product = target(&ledger, ALICE, &inv, TargetType::Product, "magento").await;
    let run = fixture.runs.add_run(Some(ALICE), RunState::Active);
    let strix = Caller::run(ALICE, "strix", &run, &inv, [], WriteBudget::new(10)).unwrap();
    let relation = |state: &str, version: Option<&str>| {
        let mut data =
            json!({"relation": "uses_product", "from": site, "to": product, "state": state});
        if let Some(version) = version {
            data["version"] = json!(version);
        }
        Draft::new(EventKind::TargetRelation, "").with_data(data)
    };
    ledger
        .append(&strix, &inv, relation("proposed", Some("2.4.1")))
        .await
        .unwrap();
    ledger
        .append(&operator(ALICE), &inv, relation("confirmed", None))
        .await
        .unwrap();
    let viewer = Viewer::operator(ALICE).unwrap();
    let view = ledger.target(&viewer, &inv, &site).await.unwrap();
    assert_eq!(view.relations.len(), 1);
    assert_eq!(
        view.relations[0].version, None,
        "the proposal's version is not in force"
    );
    ledger
        .append(&operator(ALICE), &inv, relation("confirmed", Some("2.4.2")))
        .await
        .unwrap();
    let view = ledger.target(&viewer, &inv, &site).await.unwrap();
    assert_eq!(view.relations[0].version.as_deref(), Some("2.4.2"));
}

/// Review 6: an append that waited on the lock of an investigation being
/// deleted does not land after the deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_append_lands_after_a_delete() {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let inv = investigation(&ledger, ALICE, "Racing").await;
    let mut tasks = Vec::new();
    for n in 0..40 {
        let ledger = ledger.clone();
        let inv = inv.clone();
        tasks.push(tokio::spawn(async move {
            ledger
                .append(&operator(ALICE), &inv, Draft::note(format!("racer {n}")))
                .await
        }));
    }
    tokio::task::yield_now().await;
    ledger
        .delete_investigation(&operator(ALICE), &inv)
        .await
        .unwrap();
    let size_at_delete: u64 = fixture
        .segments(ALICE, &inv)
        .iter()
        .map(|name| {
            std::fs::metadata(fixture.inv_dir(ALICE, &inv).join(name))
                .unwrap()
                .len()
        })
        .sum();
    for task in tasks {
        if let Err(error) = task.await.unwrap() {
            assert!(matches!(error, LedgerError::NotFound), "{error}");
        }
    }
    let size_after: u64 = fixture
        .segments(ALICE, &inv)
        .iter()
        .map(|name| {
            std::fs::metadata(fixture.inv_dir(ALICE, &inv).join(name))
                .unwrap()
                .len()
        })
        .sum();
    assert_eq!(size_at_delete, size_after);
}

/// Review 7: a user's status counts only their own investigations.
#[tokio::test]
async fn status_for_a_viewer_counts_only_their_investigations() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let alices = investigation(&ledger, ALICE, "Alice").await;
    note(&ledger, &operator(ALICE), &alices, &"a".repeat(4000)).await;
    investigation(&ledger, BOB, "Bob").await;
    let bob = ledger.status_for(&Viewer::operator(BOB).unwrap()).await;
    let alice = ledger.status_for(&Viewer::operator(ALICE).unwrap()).await;
    assert_eq!(bob.investigations, 1);
    assert_eq!(alice.investigations, 1);
    assert!(alice.bytes > bob.bytes + 4000);
    assert_eq!(ledger.internal_status().bytes, alice.bytes + bob.bytes);
    let json = serde_json::to_string(&bob).unwrap();
    assert!(!json.contains(&alice.bytes.to_string()) || alice.bytes == bob.bytes);
}

/// Review 8: a rebuild keeps tags that name another investigation's
/// target, whatever order investigations are rebuilt in.
#[tokio::test]
async fn a_rebuild_keeps_cross_investigation_tags() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let op = operator(ALICE);
    let mut invs = Vec::new();
    for n in 0..6 {
        invs.push(investigation(&ledger, ALICE, &format!("inv {n}")).await);
    }
    // Every investigation tags every other's target.
    let mut targets = Vec::new();
    for (n, inv) in invs.iter().enumerate() {
        targets.push(
            target(
                &ledger,
                ALICE,
                inv,
                TargetType::Site,
                &format!("s{n}.example.com"),
            )
            .await,
        );
    }
    for (n, inv) in invs.iter().enumerate() {
        for target in &targets {
            ledger
                .append(
                    &op,
                    inv,
                    Draft::note(format!("note {n}")).with_ref(Ref::target(target)),
                )
                .await
                .unwrap();
        }
    }
    let before = tag_snapshot(&ledger).await;
    drop(ledger);
    fixture.remove_index();
    let ledger = fixture.open().await;
    assert_eq!(before, tag_snapshot(&ledger).await);
}

async fn tag_snapshot(ledger: &dyson_cyber_ledger::Ledger) -> Vec<serde_json::Value> {
    let viewer = Viewer::operator(ALICE).unwrap();
    let mut out = Vec::new();
    for n in 0..6 {
        let results = ledger
            .search(&viewer, &SearchQuery::new(format!("s{n}.example.com")))
            .await
            .unwrap();
        assert_eq!(results.resolved[0].direct.hits.len(), 6);
        out.push(serde_json::to_value(results).unwrap());
    }
    out
}
