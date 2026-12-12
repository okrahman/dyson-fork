//! Findings: key, status in force, proposals and who may write what.

mod common;

use common::*;
use dyson_cyber_ledger::{
    ATTACHMENT_WRITE_BUDGET, Caller, Draft, EventKind, FindingStatus, LedgerError, Ref, RunState,
    SearchQuery, Taint, Viewer, WriteBudget,
};
use serde_json::json;

const USER: &str = "auth0|alice";

fn created(run: &str, native: &str, title: &str) -> Draft {
    Draft::new(EventKind::FindingCreated, "")
        .with_data(json!({"run_id": run, "native_id": native, "title": title}))
}

fn proposal(finding: &str, status: &str, evidence: &str) -> Draft {
    Draft::new(EventKind::FindingStatusProposed, "retest")
        .with_data(json!({"finding": finding, "status": status}))
        .with_ref(Ref::run(evidence))
}

#[tokio::test]
async fn status_in_force_is_the_operators_and_proposals_need_evidence() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Findings").await;
    let origin = fixture.runs.add_run(Some(USER), RunState::Findings);
    let retest = fixture.runs.add_run(Some(USER), RunState::Completed);
    let failed = fixture.runs.add_run(Some(USER), RunState::Other);
    for run in [&origin, &retest, &failed] {
        fixture.runs.file(run, &inv);
    }
    let importer = Caller::importer(USER, "mantis", &inv).unwrap();
    let finding = ledger
        .append(
            &importer,
            &inv,
            created(&origin, "0", "SQL injection in search"),
        )
        .await
        .unwrap();
    assert_eq!(
        finding.taint,
        Taint::Tool,
        "the title is copied from the source"
    );
    assert!(finding.refs.contains(&Ref::run(origin.clone())));
    // The key is (run, native id): the same key again is a conflict, the
    // same native id from another run is a separate finding.
    assert!(matches!(
        ledger
            .append(&importer, &inv, created(&origin, "0", "again"))
            .await,
        Err(LedgerError::Conflict(_))
    ));
    ledger
        .append(
            &importer,
            &inv,
            created(&retest, "0", "SQL injection in search"),
        )
        .await
        .unwrap();

    let strix = Caller::run(USER, "strix", &retest, &inv, [], WriteBudget::new(20)).unwrap();
    // `reproduced` must cite another run that finished cleanly.
    for evidence in [&origin, &failed] {
        let error = ledger
            .append(&strix, &inv, proposal(&finding.id, "reproduced", evidence))
            .await
            .unwrap_err();
        assert_eq!(error.status(), 400, "{error}");
    }
    let mut bare = proposal(&finding.id, "not_reproduced", &retest);
    bare.refs.clear();
    assert_eq!(
        ledger
            .append(&strix, &inv, bare)
            .await
            .unwrap_err()
            .status(),
        400
    );
    let proposed = ledger
        .append(&strix, &inv, proposal(&finding.id, "reproduced", &retest))
        .await
        .unwrap();
    // Status is the operator's; so are ready_for_review and duplicate.
    let status = |status: &str| {
        Draft::new(EventKind::FindingStatus, "")
            .with_data(json!({"finding": finding.id, "status": status}))
    };
    assert_eq!(
        ledger
            .append(&strix, &inv, status("reproduced"))
            .await
            .unwrap_err()
            .status(),
        403
    );
    for operator_only in ["ready_for_review", "duplicate"] {
        let error = ledger
            .append(&strix, &inv, proposal(&finding.id, operator_only, &retest))
            .await
            .unwrap_err();
        assert_eq!(error.status(), 403);
    }

    let viewer = Viewer::operator(USER).unwrap();
    let view = &ledger.findings(&viewer, &inv).await.unwrap()[0];
    assert_eq!(view.status, FindingStatus::Candidate);
    assert_eq!(view.open_proposals.len(), 1);
    assert_eq!(view.open_proposals[0].event_id, proposed.id);
    assert_eq!(view.open_proposals[0].status, FindingStatus::Reproduced);

    let set = ledger
        .append(&operator(USER), &inv, status("reproduced"))
        .await
        .unwrap();
    let view = &ledger.findings(&viewer, &inv).await.unwrap()[0];
    assert_eq!(view.status, FindingStatus::Reproduced);
    assert_eq!(view.status_event.as_deref(), Some(set.id.as_str()));
    assert!(view.open_proposals.is_empty());
    ledger
        .append(&operator(USER), &inv, status("ready_for_review"))
        .await
        .unwrap();
    let views = ledger.findings(&viewer, &inv).await.unwrap();
    assert_eq!(views[0].status, FindingStatus::ReadyForReview);
    assert_eq!(views[1].status, FindingStatus::Candidate);
}

#[tokio::test]
async fn an_attached_reviewer_reviews_and_proposes_but_creates_nothing() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Review").await;
    let other = investigation(&ledger, USER, "Elsewhere").await;
    let run = fixture.runs.add_run(Some(USER), RunState::Findings);
    let retest = fixture.runs.add_run(Some(USER), RunState::Completed);
    fixture.runs.file(&run, &inv);
    fixture.runs.file(&retest, &inv);
    let finding = ledger
        .append(&operator(USER), &inv, created(&run, "3", "Open redirect"))
        .await
        .unwrap();
    let budget = WriteBudget::new(ATTACHMENT_WRITE_BUDGET);
    let reviewer = Caller::attached(USER, "att-1", &inv, budget.clone()).unwrap();
    let review = ledger
        .append(
            &reviewer,
            &inv,
            Draft::new(
                EventKind::Review,
                "The redirect target is not validated; agree.",
            )
            .with_data(json!({"finding": finding.id, "verdict": "agree"})),
        )
        .await
        .unwrap();
    assert_eq!(review.taint, Taint::Agent);
    assert_eq!(review.actor.attachment_id.as_deref(), Some("att-1"));
    assert_eq!(review.actor.user_id.as_deref(), Some(USER));
    ledger
        .append(
            &reviewer,
            &inv,
            proposal(&finding.id, "reproduced", &retest),
        )
        .await
        .unwrap();
    for refused in [
        created(&retest, "9", "mine"),
        Draft::new(EventKind::Hypothesis, "maybe"),
        Draft::new(EventKind::FindingStatus, "")
            .with_data(json!({"finding": finding.id, "status": "rejected"})),
    ] {
        assert_eq!(
            ledger
                .append(&reviewer, &inv, refused)
                .await
                .unwrap_err()
                .status(),
            403
        );
    }
    // Severity reviews name a severity.
    assert_eq!(
        ledger
            .append(
                &reviewer,
                &inv,
                Draft::new(EventKind::Review, "lower")
                    .with_data(json!({"finding": finding.id, "verdict": "severity"}))
            )
            .await
            .unwrap_err()
            .status(),
        400
    );
    // Its one investigation only.
    let not_found = ledger
        .findings(reviewer.viewer(), &other)
        .await
        .unwrap_err();
    assert!(matches!(not_found, LedgerError::NotFound));
    assert!(matches!(
        ledger.append(&reviewer, &other, Draft::note("hi")).await,
        Err(LedgerError::NotFound)
    ));
    assert_eq!(budget.used(), 2);
    // A harness may not review.
    let strix = Caller::run(USER, "strix", &run, &inv, [], WriteBudget::new(5)).unwrap();
    assert_eq!(
        ledger
            .append(
                &strix,
                &inv,
                Draft::new(EventKind::Review, "x")
                    .with_data(json!({"finding": finding.id, "verdict": "agree"}))
            )
            .await
            .unwrap_err()
            .status(),
        403
    );
    let view = &ledger
        .findings(&Viewer::operator(USER).unwrap(), &inv)
        .await
        .unwrap()[0];
    assert_eq!(view.reviews, [review.id]);
    assert_eq!(
        view.status,
        FindingStatus::Candidate,
        "a review changes no status"
    );
}

#[tokio::test]
async fn agents_see_tool_call_excerpts_only_through_read_event() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Tools").await;
    let run = fixture.runs.add_run(Some(USER), RunState::Completed);
    fixture.runs.file(&run, &inv);
    let importer = Caller::importer(USER, "strix", &inv).unwrap();
    let call = ledger
        .append(
            &importer,
            &inv,
            Draft::new(EventKind::ToolCall, "")
                .with_source_key(format!("strix:{run}:c1"))
                .with_data(json!({
                    "source": "strix", "run_id": run, "call_id": "c1", "tool": "browser_navigate",
                    "status": "ok", "arguments": {"url": "https://shop.example.com/admin", "long": "x".repeat(400)},
                    "result_excerpt": "Welcome, administrator zebracorn", "content_state": "summarised",
                })),
        )
        .await
        .unwrap();
    assert_eq!(
        call.data["arguments"]["long"].as_str().unwrap().len(),
        256,
        "values cut to 256"
    );
    let strix = Caller::run(USER, "strix", &run, &inv, [], WriteBudget::new(5)).unwrap();
    let agent = strix.viewer();
    let listed = ledger.events_after(agent, &inv, 0, 50).await.unwrap();
    let listed_call = listed.iter().find(|e| e.id == call.id).unwrap();
    assert!(listed_call.data.get("result_excerpt").is_none());
    assert_eq!(listed_call.data["tool"], "browser_navigate");
    assert_eq!(
        ledger.read_event(agent, &call.id).await.unwrap().data["result_excerpt"],
        "Welcome, administrator zebracorn"
    );
    // Excerpts are searchable by the operator, not by agents.
    let operator_hits = ledger
        .search(
            &Viewer::operator(USER).unwrap(),
            &SearchQuery::new("zebracorn"),
        )
        .await
        .unwrap();
    assert_eq!(operator_hits.text_mentions.hits.len(), 1);
    let agent_hits = ledger
        .search(agent, &SearchQuery::new("zebracorn"))
        .await
        .unwrap();
    assert!(agent_hits.text_mentions.hits.is_empty());
    let by_tool = ledger
        .search(agent, &SearchQuery::new("browser_navigate"))
        .await
        .unwrap();
    assert_eq!(by_tool.text_mentions.hits.len(), 1);
    assert!(
        by_tool.text_mentions.hits[0]
            .event
            .data
            .get("result_excerpt")
            .is_none()
    );
}
