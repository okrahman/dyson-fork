//! Mirror view: receipts, watermark, refused segments, restore signal and
//! purge gating (acceptance step 6, the ledger's side).

mod common;

use common::*;
use dyson_cyber_ledger::{EventKind, Limits, MirrorStatus, Viewer, user_key};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const USER: &str = "auth0|alice";

fn receipt(bytes: &[u8]) -> Value {
    json!({"len": bytes.len(), "sha256": hex::encode(Sha256::digest(bytes))})
}

fn path(inv: &str, name: &str) -> String {
    format!(
        "kb/ledger/users/{}/investigations/{inv}/{name}",
        user_key(USER)
    )
}

/// Byte length of the first `lines` lines.
fn prefix(bytes: &[u8], lines: usize) -> usize {
    bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .nth(lines - 1)
        .map(|(i, _)| i + 1)
        .unwrap()
}

#[tokio::test]
async fn the_watermark_never_passes_the_receipt_and_is_unknown_without_one() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Mirror").await;
    for n in 0..3 {
        note(&ledger, &operator(USER), &inv, &format!("note {n}")).await;
    }
    let viewer = Viewer::operator(USER).unwrap();
    let view = ledger.mirror_view(&viewer, &inv).await.unwrap();
    assert_eq!(
        (view.last_seq, view.mirrored_through_seq),
        (4, None),
        "no status yet"
    );
    let segment = fixture.segments(USER, &inv).pop().unwrap();
    let bytes = std::fs::read(fixture.inv_dir(USER, &inv).join(&segment)).unwrap();
    let apply = |receipts: Value| {
        let ledger = &ledger;
        async move {
            ledger
                .apply_mirror_status(MirrorStatus::parse(&json!({"receipts": receipts, "restore": "not_applicable", "configured_since_start": true})))
                .await
                .unwrap();
        }
    };
    // No receipt for this investigation: unknown.
    apply(json!({})).await;
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        None
    );
    // Two lines, then a mid-line cut: the watermark is the last whole line.
    apply(json!({path(&inv, &segment): receipt(&bytes[..prefix(&bytes, 2)])})).await;
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        Some(2)
    );
    apply(json!({path(&inv, &segment): receipt(&bytes[..prefix(&bytes, 3) + 5])})).await;
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        Some(3)
    );
    // A receipt that is not our prefix proves nothing.
    apply(json!({path(&inv, &segment): {"len": prefix(&bytes, 2), "sha256": "0".repeat(64)}}))
        .await;
    assert_eq!(
        ledger
            .mirror_view(&viewer, &inv)
            .await
            .unwrap()
            .mirrored_through_seq,
        None
    );
    // Full receipt, then more writes: it stays at what was received.
    apply(json!({path(&inv, &segment): receipt(&bytes)})).await;
    note(&ledger, &operator(USER), &inv, "after the receipt").await;
    let view = ledger.mirror_view(&viewer, &inv).await.unwrap();
    assert_eq!((view.last_seq, view.mirrored_through_seq), (5, Some(4)));
    // Another user cannot see this investigation's mirror state.
    assert_eq!(
        ledger
            .mirror_view(&Viewer::operator("auth0|bob").unwrap(), &inv)
            .await
            .unwrap_err()
            .status(),
        404
    );
}

#[tokio::test]
async fn the_watermark_runs_across_segments_in_order() {
    let fixture = Fixture::with_limits(Limits {
        segment_bytes: 500,
        ..Limits::default()
    });
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Segments").await;
    for n in 0..8 {
        note(
            &ledger,
            &operator(USER),
            &inv,
            &format!("note number {n} with some padding text"),
        )
        .await;
    }
    let segments = fixture.segments(USER, &inv);
    assert!(segments.len() >= 3);
    let dir = fixture.inv_dir(USER, &inv);
    let first = std::fs::read(dir.join(&segments[0])).unwrap();
    let second = std::fs::read(dir.join(&segments[1])).unwrap();
    let first_lines = first.split(|b| *b == b'\n').count() as u64 - 1;
    let status = json!({
        "receipts": {
            path(&inv, &segments[0]): receipt(&first),
            path(&inv, &segments[1]): receipt(&second[..prefix(&second, 1)]),
            // A later segment's receipt cannot skip the gap before it.
            path(&inv, &segments[2]): receipt(&std::fs::read(dir.join(&segments[2])).unwrap()),
        },
        "restore": "not_applicable", "configured_since_start": true,
    });
    ledger
        .apply_mirror_status(MirrorStatus::parse(&status))
        .await
        .unwrap();
    let view = ledger
        .mirror_view(&Viewer::operator(USER).unwrap(), &inv)
        .await
        .unwrap();
    assert_eq!(view.mirrored_through_seq, Some(first_lines + 1));
}

#[tokio::test]
async fn diverged_segments_are_recorded_once_and_writing_continues() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Diverged").await;
    note(&ledger, &operator(USER), &inv, "x").await;
    let segment = fixture.segments(USER, &inv).pop().unwrap();
    let status = MirrorStatus::parse(&json!({
        "diverged": [format!("workspace/{}", path(&inv, &segment)), "workspace/kb/testing/run/report.md"],
        "restore": "not_applicable", "configured_since_start": true,
    }));
    let applied = ledger.apply_mirror_status(status.clone()).await.unwrap();
    assert_eq!(applied.refused.len(), 1);
    assert!(
        ledger
            .apply_mirror_status(status)
            .await
            .unwrap()
            .refused
            .is_empty(),
        "once"
    );
    note(&ledger, &operator(USER), &inv, "after").await;
    assert_eq!(fixture.segments(USER, &inv).len(), 2);
    let viewer = Viewer::operator(USER).unwrap();
    assert_eq!(
        ledger.mirror_view(&viewer, &inv).await.unwrap().not_durable,
        [segment]
    );
    let recoveries = ledger
        .events_after(&viewer, &inv, 0, 50)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::Recovery)
        .count();
    assert_eq!(recoveries, 1);
}

#[tokio::test]
async fn the_restore_status_opens_the_gate_and_purges_wait_for_the_manifest_receipt() {
    let fixture = Fixture::new();
    let inv;
    {
        let ledger = fixture.open().await;
        inv = investigation(&ledger, USER, "Doomed").await;
        ledger
            .delete_investigation(&operator(USER), &inv)
            .await
            .unwrap();
    }
    // A new volume: the gate waits for a configured, completed restore.
    std::fs::remove_dir_all(fixture.state_dir()).unwrap();
    fixture.reboot("boot-2");
    let ledger = fixture.open_closed().await;
    let waiting = ledger
        .apply_mirror_status(MirrorStatus::parse(
            &json!({"restore": "complete", "restore_id": "r1"}),
        ))
        .await
        .unwrap();
    assert!(!waiting.gate_writable, "not configured since start");
    let manifest_path = path(&inv, "manifest.json");
    let deleted_manifest =
        std::fs::read(fixture.inv_dir(USER, &inv).join("manifest.json")).unwrap();
    // Swarm still holds the old manifest: no purge.
    let applied = ledger
        .apply_mirror_status(MirrorStatus::parse(&json!({
            "restore": "complete", "restore_id": "r1", "configured_since_start": true,
            "receipts": {manifest_path.clone(): receipt(b"{\"id\":\"old\"}")},
        })))
        .await
        .unwrap();
    assert!(applied.gate_writable);
    assert!(applied.purged.is_empty());
    assert_eq!(ledger.internal_pending_purges(), std::slice::from_ref(&inv));
    // Swarm holds the deleted manifest: the segments go.
    let applied = ledger
        .apply_mirror_status(MirrorStatus::parse(&json!({
            "restore": "complete", "restore_id": "r1", "configured_since_start": true,
            "receipts": {manifest_path: receipt(&deleted_manifest)},
        })))
        .await
        .unwrap();
    assert_eq!(applied.purged, std::slice::from_ref(&inv));
    assert!(fixture.segments(USER, &inv).is_empty());
}
