//! A state replay under a running Glitch (third review, finding 1): the
//! sidecar's replay lock and generation keep writes off rewritten files.
//! The sidecar's side is played here by hand.

mod common;

use std::fs::{File, OpenOptions};

use common::*;
use dyson_cyber_ledger::{Draft, LedgerError, RestoreSignal};

const USER: &str = "auth0|alice";

fn sidecar_takes_the_lock(fixture: &Fixture, generation: &str) -> File {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(fixture.state_dir().join("replay.lock"))
        .unwrap();
    lock.lock().unwrap();
    std::fs::write(fixture.state_dir().join("replay.gen"), generation).unwrap();
    lock
}

fn read_only(result: Result<impl std::fmt::Debug, LedgerError>) -> bool {
    matches!(result, Err(LedgerError::ReadOnly(_)))
}

#[tokio::test]
async fn no_write_lands_during_or_after_a_replay_until_its_restore_signal() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let op = operator(USER);
    let inv = investigation(&ledger, USER, "Replay").await;
    ledger
        .append(&op, &inv, Draft::note("before"))
        .await
        .unwrap();

    // The replay runs: writes are refused and the gate closes.
    let lock = sidecar_takes_the_lock(&fixture, "g1");
    assert!(read_only(
        ledger.append(&op, &inv, Draft::note("during")).await
    ));
    assert!(!ledger.gate().writable());
    // A pending status cannot reopen it while the replay holds the lock.
    assert!(
        !ledger
            .open_gate(RestoreSignal::Pending)
            .await
            .unwrap()
            .writable()
    );

    // The replay ended, but this Glitch has not seen its restore status:
    // still refused, though the lock is free.
    drop(lock);
    assert!(read_only(
        ledger.append(&op, &inv, Draft::note("after")).await
    ));

    // The completed replay's signal reopens it in a new epoch.
    let gate = ledger
        .open_gate(RestoreSignal::Complete {
            restore_id: "r2".into(),
        })
        .await
        .unwrap();
    assert!(gate.writable());
    ledger
        .append(&op, &inv, Draft::note("reopened"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_replay_missed_entirely_is_caught_by_its_generation() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let op = operator(USER);
    let inv = investigation(&ledger, USER, "Missed").await;
    // A whole replay between two writes, lock taken and released, and no
    // status polled meanwhile.
    drop(sidecar_takes_the_lock(&fixture, "g1"));
    assert!(read_only(
        ledger.append(&op, &inv, Draft::note("stale")).await
    ));
    assert!(!ledger.gate().writable());
}

#[tokio::test]
async fn a_write_in_flight_holds_the_replay_back() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Order").await;
    // Writes take the lock shared and let it go when done: a free lock
    // after a write proves the write released it.
    ledger
        .append(&operator(USER), &inv, Draft::note("one"))
        .await
        .unwrap();
    let lock = File::open(fixture.state_dir().join("replay.lock")).unwrap();
    lock.try_lock().unwrap();
}
