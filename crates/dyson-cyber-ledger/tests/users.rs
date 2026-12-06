//! User separation at the store level (acceptance step 5, the parts that
//! do not need HTTP or Swarm).

mod common;

use common::*;
use dyson_cyber_ledger::{
    Caller, Draft, EventKind, Ledger, LedgerError, Ref, RunState, SearchQuery, TargetType, Viewer,
    WriteBudget,
};
use serde_json::json;

const ALICE: &str = "auth0|alice";
const BOB: &str = "auth0|bob";

fn not_found<T: std::fmt::Debug>(result: Result<T, LedgerError>) {
    match result {
        Err(LedgerError::NotFound) => {}
        other => panic!("expected not found, got {other:?}"),
    }
}

struct Alice {
    inv: String,
    note: String,
    target: String,
    finding: String,
}

async fn alice_world(fixture: &Fixture, ledger: &Ledger) -> Alice {
    let inv = investigation(ledger, ALICE, "Alice's program").await;
    let target = target(ledger, ALICE, &inv, TargetType::Site, "shop.example.com").await;
    let note = tagged_note(
        ledger,
        &operator(ALICE),
        &inv,
        &target,
        "Alice's secret observation",
    )
    .await;
    let run = fixture.runs.add_run(Some(ALICE), RunState::Findings);
    fixture.runs.file(&run, &inv);
    let finding = ledger
        .append(
            &Caller::importer(ALICE, "mantis", &inv).unwrap(),
            &inv,
            Draft::new(EventKind::FindingCreated, "")
                .with_data(json!({"run_id": run, "native_id": "1", "title": "IDOR on orders"})),
        )
        .await
        .unwrap();
    Alice {
        inv,
        note: note.id,
        target,
        finding: finding.id,
    }
}

#[tokio::test]
async fn another_users_investigation_is_indistinguishable_from_a_missing_one() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let alice = alice_world(&fixture, &ledger).await;
    let bob = Viewer::operator(BOB).unwrap();
    let missing = "0123456789abcdef0123456789abcdef";
    for id in [alice.inv.as_str(), missing] {
        not_found(ledger.investigation(&bob, id).await);
        not_found(ledger.events_after(&bob, id, 0, 50).await);
        not_found(ledger.targets(&bob, id).await);
        not_found(ledger.target(&bob, id, &alice.target).await);
        not_found(ledger.findings(&bob, id).await);
        not_found(ledger.thread(&bob, id, &alice.note, 0, 20).await);
        not_found(ledger.read_set(&bob, id, "f".repeat(32).as_str()).await);
        not_found(
            ledger
                .wait_events(&bob, id, 0, 10, std::time::Duration::from_millis(10))
                .await,
        );
        not_found(
            ledger
                .append(&operator(BOB), id, Draft::note("hello"))
                .await,
        );
        not_found(ledger.delete_investigation(&operator(BOB), id).await);
    }
    for id in [&alice.note, &alice.finding, &alice.target] {
        not_found(ledger.read_event(&bob, id).await);
        let forged = id.replace(&alice.inv, missing);
        not_found(ledger.read_event(&bob, &forged).await);
    }
    // Same error text either way.
    let theirs = ledger.investigation(&bob, &alice.inv).await.unwrap_err();
    let nobody = ledger.investigation(&bob, missing).await.unwrap_err();
    assert_eq!(theirs.to_string(), nobody.to_string());
    assert_eq!(theirs.status(), nobody.status());
    // Listing: Bob sees only his own.
    assert!(ledger.list_investigations(&bob).await.unwrap().is_empty());
    let bobs = investigation(&ledger, BOB, "Bob's program").await;
    let listed: Vec<String> = ledger
        .list_investigations(&bob)
        .await
        .unwrap()
        .into_iter()
        .map(|view| view.id)
        .collect();
    assert_eq!(listed, [bobs]);
    // Alice still sees hers.
    let alice_viewer = Viewer::operator(ALICE).unwrap();
    assert_eq!(
        ledger
            .list_investigations(&alice_viewer)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ledger
            .findings(&alice_viewer, &alice.inv)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn two_users_tagging_the_same_site_see_nothing_of_each_other() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let mut invs = Vec::new();
    for user in [ALICE, BOB] {
        let inv = investigation(&ledger, user, &format!("{user} shop")).await;
        let op = operator(user);
        let site = target(&ledger, user, &inv, TargetType::Site, "shop.example.com").await;
        let product = target(&ledger, user, &inv, TargetType::Product, "magento").await;
        relation(
            &ledger,
            &op,
            &inv,
            "uses_product",
            &site,
            &product,
            "confirmed",
        )
        .await;
        let other = target(
            &ledger,
            user,
            &inv,
            TargetType::Site,
            "api.shop.example.com",
        )
        .await;
        relation(&ledger, &op, &inv, "same_site", &site, &other, "proposed").await;
        tagged_note(&ledger, &op, &inv, &site, &format!("{user} direct hit")).await;
        tagged_note(&ledger, &op, &inv, &product, &format!("{user} product hit")).await;
        note(
            &ledger,
            &op,
            &inv,
            &format!("{user} mentions shop.example.com in passing"),
        )
        .await;
        invs.push(inv);
    }
    for (index, user) in [ALICE, BOB].into_iter().enumerate() {
        let viewer = Viewer::operator(user).unwrap();
        let other_user = [ALICE, BOB][1 - index];
        for text in ["shop.example.com", "magento", "passing", "hit"] {
            let mut query = SearchQuery::new(text);
            query.include_proposed = true;
            let results = ledger.search(&viewer, &query).await.unwrap();
            let json = serde_json::to_string(&results).unwrap();
            assert!(
                !json.contains(other_user),
                "{user} saw {other_user} for {text}: {json}"
            );
            assert!(
                !json.contains(&invs[1 - index]),
                "{user} saw the other investigation ID"
            );
            for resolved in &results.resolved {
                assert_eq!(resolved.targets.len(), 1, "one target row: their own");
                assert!(resolved.direct.hits.len() <= 1);
                assert_eq!(resolved.related.more_not_shown, 0);
                assert!(resolved.proposed.len() <= 1);
            }
            assert!(results.text_mentions.hits.len() <= 2);
        }
        let site = ledger
            .search(&viewer, &SearchQuery::new("shop.example.com"))
            .await
            .unwrap();
        assert_eq!(site.resolved[0].direct.hits.len(), 1);
        assert_eq!(site.resolved[0].related.hits.len(), 1);
        assert_eq!(site.resolved[0].proposed.len(), 1);
        assert_eq!(site.text_mentions.hits.len(), 1);
        // Coverage on an empty result names only the viewer's own.
        let empty = ledger
            .search(&viewer, &SearchQuery::new("nothing-here.example"))
            .await
            .unwrap();
        let coverage = empty.coverage.unwrap();
        assert_eq!(coverage.len(), 1);
        assert_eq!(coverage[0].investigation, invs[index]);
    }
}

#[tokio::test]
async fn a_run_capability_reads_only_its_read_set_and_grants_stay_within_one_user() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let home = investigation(&ledger, ALICE, "Home").await;
    let second = investigation(&ledger, ALICE, "Second").await;
    let third = investigation(&ledger, ALICE, "Third").await;
    let bobs = investigation(&ledger, BOB, "Bob's").await;
    note(&ledger, &operator(ALICE), &second, "granted text").await;
    note(&ledger, &operator(ALICE), &third, "ungranted text").await;
    note(&ledger, &operator(BOB), &bobs, "bob text").await;
    let run = fixture.runs.add_run(Some(ALICE), RunState::Active);
    let bob_run = fixture.runs.add_run(Some(BOB), RunState::Active);

    // Bob cannot grant Alice's investigation, nor grant into hers.
    not_found(
        ledger
            .grant_read(&operator(BOB), &bobs, &bob_run, std::slice::from_ref(&home))
            .await,
    );
    not_found(
        ledger
            .grant_read(&operator(BOB), &home, &bob_run, std::slice::from_ref(&bobs))
            .await,
    );
    // Alice cannot grant Bob's.
    not_found(
        ledger
            .grant_read(&operator(ALICE), &home, &run, std::slice::from_ref(&bobs))
            .await,
    );
    // Alice grants her own second investigation to the run.
    let set = ledger
        .grant_read(&operator(ALICE), &home, &run, std::slice::from_ref(&second))
        .await
        .unwrap();
    assert_eq!(set, [home.clone(), second.clone()].into_iter().collect());
    // Only an operator grants.
    let strix_budget = WriteBudget::new(10);
    let strix = Caller::run(
        ALICE,
        "strix",
        &run,
        &home,
        set.clone(),
        strix_budget.clone(),
    )
    .unwrap();
    let error = ledger
        .grant_read(&strix, &home, &run, std::slice::from_ref(&third))
        .await
        .unwrap_err();
    assert_eq!(error.status(), 403);

    // A capability built with Bob's investigation in its set still cannot
    // read it: the user does not match.
    let mut widened = set.clone();
    widened.insert(bobs.clone());
    let strix = Caller::run(ALICE, "strix", &run, &home, widened, strix_budget).unwrap();
    let viewer = strix.viewer();
    ledger.events_after(viewer, &second, 0, 10).await.unwrap();
    not_found(ledger.events_after(viewer, &third, 0, 10).await);
    not_found(ledger.events_after(viewer, &bobs, 0, 10).await);
    let results = ledger
        .search(viewer, &SearchQuery::new("text"))
        .await
        .unwrap();
    assert_eq!(
        results
            .text_mentions
            .hits
            .iter()
            .map(|h| h.event.body.as_str())
            .collect::<Vec<_>>(),
        ["granted text"]
    );
    // It writes only to its home: a granted investigation is readable
    // but not writable; anything else is not found.
    note(&ledger, &strix, &home, "posted at home").await;
    assert_eq!(
        ledger
            .append(&strix, &second, Draft::note("x"))
            .await
            .unwrap_err()
            .status(),
        403
    );
    not_found(ledger.append(&strix, &bobs, Draft::note("x")).await);
    not_found(ledger.append(&strix, &third, Draft::note("x")).await);
    // A ref to another investigation is the operator's alone.
    let error = ledger
        .append(
            &strix,
            &home,
            Draft::note("see there").with_ref(Ref::new(
                dyson_cyber_ledger::RefKind::Investigation,
                second.clone(),
            )),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 403);

    // The read set is recomputed from the ledger, per run.
    let viewer = Viewer::operator(ALICE).unwrap();
    assert_eq!(ledger.read_set(&viewer, &home, &run).await.unwrap(), set);
    let other_run = fixture.runs.add_run(Some(ALICE), RunState::Active);
    assert_eq!(
        ledger.read_set(&viewer, &home, &other_run).await.unwrap(),
        [home.clone()].into_iter().collect()
    );
}

#[tokio::test]
async fn users_link_only_their_own_runs_and_sessions() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, ALICE, "Links").await;
    let op = operator(ALICE);
    let mine = fixture.runs.add_run(Some(ALICE), RunState::Completed);
    let legacy = fixture.runs.add_run(None, RunState::Completed);
    let bobs = fixture.runs.add_run(Some(BOB), RunState::Completed);
    let link = |run: &str| Draft::new(EventKind::RunLinked, "").with_data(json!({"run_id": run}));
    ledger.append(&op, &inv, link(&mine)).await.unwrap();
    ledger.append(&op, &inv, link(&legacy)).await.unwrap();
    let error = ledger.append(&op, &inv, link(&bobs)).await.unwrap_err();
    assert_eq!(error.status(), 400);
    let unknown = ledger
        .append(&op, &inv, link("f".repeat(32).as_str()))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        unknown.to_string(),
        "Bob's run reads as unknown"
    );
    let session = fixture.runs.add_session(Some(BOB));
    assert!(
        ledger
            .append(
                &op,
                &inv,
                Draft::new(EventKind::SessionLinked, "").with_data(json!({"session_id": session}))
            )
            .await
            .is_err()
    );
    // The server links at creation; a harness cannot.
    let server = Caller::server(ALICE, &inv).unwrap();
    let fresh = fixture.runs.add_run(Some(ALICE), RunState::Active);
    // At creation the server links only a run filed in that investigation.
    assert_eq!(
        ledger
            .append(&server, &inv, link(&fresh))
            .await
            .unwrap_err()
            .status(),
        400
    );
    fixture.runs.file(&fresh, &inv);
    ledger.append(&server, &inv, link(&fresh)).await.unwrap();
    let strix = Caller::run(ALICE, "strix", &fresh, &inv, [], WriteBudget::new(5)).unwrap();
    assert_eq!(
        ledger
            .append(&strix, &inv, link(&mine))
            .await
            .unwrap_err()
            .status(),
        403
    );
    assert_eq!(
        ledger
            .append(&server, &inv, Draft::note("chatty"))
            .await
            .unwrap_err()
            .status(),
        403
    );
}
