//! Run requests from an attached analyst (`request_run`, `run_request`)
//! and the operator's decisions (`run_request_decided`): roles, the
//! request shape, budgets under the write lock, exactly-once decisions,
//! stale requests and replay (`docs/plans/glitch_companion_agent.md`).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use dyson_cyber_ledger::{
    AttachRequest, AttachedRole, Caller, Draft, EventKind, Ledger, LedgerError, NoReports,
    Principal, RunDecision, RunRequestFields, RunRequestValidator, RunState, ToolSet,
    ValidatedRunRequest, Viewer, WriteBudget, attached_tool_schemas, tool_names, tool_schemas,
};
use serde_json::{Value, json};

const USER: &str = "auth0|alice";

/// Glitch's validator, played by the test: a URL target needs a boundary
/// for its host; `refused.example.com` is refused; calls are counted.
#[derive(Default)]
struct Harnesses {
    calls: AtomicUsize,
}

impl RunRequestValidator for Harnesses {
    fn validate(&self, request: &RunRequestFields) -> Result<ValidatedRunRequest, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if request.target.contains("refused.example.com") {
            return Err("The address policy refuses this host".into());
        }
        let host = request
            .target
            .strip_prefix("https://")
            .map(|rest| rest.split('/').next().unwrap_or_default().to_owned());
        Ok(ValidatedRunRequest {
            needs_engagement: host.is_some(),
            target_host: host,
        })
    }
}

struct World {
    fixture: Fixture,
    ledger: Arc<Ledger>,
    tools: ToolSet,
    validator: Arc<Harnesses>,
    inv: String,
    other: String,
    run: String,
}

async fn world() -> World {
    let fixture = Fixture::new();
    let ledger = Arc::new(fixture.open().await);
    let inv = investigation(&ledger, USER, "Requests").await;
    let other = investigation(&ledger, USER, "Elsewhere").await;
    let run = fixture.runs.add_run(Some(USER), RunState::Completed);
    fixture.runs.file(&run, &inv);
    let validator = Arc::new(Harnesses::default());
    let tools =
        ToolSet::new(ledger.clone(), Arc::new(NoReports)).with_run_requests(validator.clone());
    World {
        fixture,
        ledger,
        tools,
        validator,
        inv,
        other,
        run,
    }
}

async fn attach(world: &World, id: &str, role: AttachedRole, lifetime: Duration) -> Principal {
    world
        .ledger
        .attach(
            &operator(USER),
            &world.inv,
            AttachRequest {
                attachment_id: id.into(),
                role,
                evidence: false,
                label: Some(format!("{id} (declared)")),
                lifetime,
            },
        )
        .await
        .unwrap();
    Principal::attachment(&world.ledger.attachment(USER, id).await.unwrap()).unwrap()
}

async fn analyst(world: &World, id: &str) -> Principal {
    attach(world, id, AttachedRole::Analyst, Duration::from_hours(1)).await
}

fn web(n: usize) -> Value {
    json!({"harness": "strix", "target": format!("https://shop{n}.example.com/"), "mode": "quick", "instruction": "Check the login form"})
}

async fn request_run(world: &World, principal: &Principal, args: Value) -> Result<String, u16> {
    world
        .tools
        .call(principal, "request_run", &args)
        .await
        .map(|value| value["id"].as_str().unwrap().to_owned())
        .map_err(|error| error.code)
}

async fn decide(
    world: &World,
    inv: &str,
    request: &str,
    decision: RunDecision,
    run: &str,
) -> Result<dyson_cyber_ledger::RunRequestView, u16> {
    let run = run.to_owned();
    world
        .ledger
        .decide_run_request(
            &operator(USER),
            inv,
            request,
            decision,
            |_| async move { Ok::<_, LedgerError>((run, ())) },
            |()| {},
        )
        .await
        .map(|(view, _)| view)
        .map_err(|error| error.status())
}

fn kinds_of(events: &[dyson_cyber_ledger::Event], kind: EventKind) -> usize {
    events.iter().filter(|event| event.kind == kind).count()
}

async fn all(world: &World) -> Vec<dyson_cyber_ledger::Event> {
    world
        .ledger
        .events_after(&Viewer::operator(USER).unwrap(), &world.inv, 0, 200)
        .await
        .unwrap()
}

#[tokio::test]
async fn only_an_analyst_has_request_run_and_its_writes() {
    let world = world().await;
    let reviewer = attach(
        &world,
        "rev",
        AttachedRole::Reviewer,
        Duration::from_hours(1),
    )
    .await;
    let analyst = analyst(&world, "ana").await;
    assert_eq!(reviewer.attached_role(), Some(AttachedRole::Reviewer));
    assert_eq!(analyst.attached_role(), Some(AttachedRole::Analyst));
    let names = |principal: &Principal| -> Vec<String> {
        tool_schemas(principal)["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    };
    // The principal's list is the one Swarm serves for the same role.
    assert_eq!(
        tool_schemas(&analyst),
        attached_tool_schemas(AttachedRole::Analyst, false)
    );
    assert_eq!(
        tool_schemas(&reviewer),
        attached_tool_schemas(AttachedRole::Reviewer, false)
    );
    assert!(!names(&reviewer).contains(&"request_run".to_owned()));
    assert!(!tool_names(&reviewer).contains("request_run"));
    assert!(names(&analyst).contains(&"request_run".to_owned()));
    assert!(tool_names(&analyst).contains("request_run"));
    // A reviewer calling it by name: no such tool, and nothing validated.
    assert_eq!(request_run(&world, &reviewer, web(1)).await, Err(404));
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 0);
    // Nor does a run or a parent-agent session have it.
    let run = Principal::run(
        USER,
        "strix",
        &world.run,
        &world.inv,
        [],
        true,
        WriteBudget::new(9),
    )
    .unwrap();
    let session_id = world.fixture.runs.add_session(Some(USER));
    let session = Principal::session(USER, &session_id, &world.inv, [], true, None).unwrap();
    for principal in [&run, &session] {
        assert!(!tool_names(principal).contains("request_run"));
        assert!(!names(principal).contains(&"request_run".to_owned()));
        assert_eq!(request_run(&world, principal, web(1)).await, Err(404));
    }
    // A reviewer writes no hypothesis or observation; an analyst does.
    for kind in ["hypothesis", "observation"] {
        let args = json!({"kind": kind, "body": "The session cookie lacks SameSite"});
        assert_eq!(
            world
                .tools
                .call(&reviewer, "post", &args)
                .await
                .unwrap_err()
                .code,
            403,
            "{kind}"
        );
        world.tools.call(&analyst, "post", &args).await.unwrap();
    }
    let id = request_run(&world, &analyst, web(1)).await.unwrap();
    let event = world
        .ledger
        .read_event(&Viewer::operator(USER).unwrap(), &id)
        .await
        .unwrap();
    assert_eq!(event.kind, EventKind::RunRequest);
    assert_eq!(event.actor.kind.as_str(), "attached");
    assert_eq!(event.body, "Check the login form");
    assert_eq!(event.data["target_host"], "shop1.example.com");
    assert_eq!(event.data["needs_engagement"], true);
}

#[tokio::test]
async fn an_analyst_creates_no_finding_sets_no_status_and_decides_nothing() {
    let world = world().await;
    let analyst = analyst(&world, "ana").await;
    let finding = world
        .ledger
        .append(
            &operator(USER),
            &world.inv,
            Draft::new(EventKind::FindingCreated, "")
                .with_data(json!({"run_id": world.run, "native_id": "1", "title": "XSS"})),
        )
        .await
        .unwrap()
        .id;
    let refused = world
        .tools
        .call(
            &analyst,
            "create_finding",
            &json!({ "run_id": world.run, "native_id": "2", "title": "x"}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, 404);
    let caller = world
        .ledger
        .attachment(USER, "ana")
        .await
        .unwrap()
        .caller()
        .unwrap();
    assert_eq!(caller.attached_role(), Some(AttachedRole::Analyst));
    let request = request_run(&world, &analyst, web(1)).await.unwrap();
    for draft in [
        Draft::new(EventKind::FindingStatus, "")
            .with_data(json!({"finding": finding, "status": "reproduced"})),
        Draft::new(EventKind::FindingCreated, "")
            .with_data(json!({"run_id": world.run, "native_id": "3", "title": "x"})),
        Draft::new(EventKind::RunRequestDecided, "")
            .with_data(json!({"request": request, "decision": "rejected"})),
        Draft::new(EventKind::RunRequestDecided, "")
            .with_data(json!({"request": request, "decision": "approved", "run_id": world.run})),
    ] {
        let kind = draft.kind;
        let error = world
            .ledger
            .append(&caller, &world.inv, draft)
            .await
            .unwrap_err();
        assert_eq!(error.status(), 403, "{kind}");
    }
    // The operator writes no run_request, and decides only through
    // decide_run_request, never with a plain append.
    let decided = world
        .ledger
        .append(
            &operator(USER),
            &world.inv,
            Draft::new(EventKind::RunRequestDecided, "")
                .with_data(json!({"request": request, "decision": "rejected"})),
        )
        .await
        .unwrap_err();
    assert_eq!(decided.status(), 403);
    let forged = world
        .ledger
        .append(
            &operator(USER),
            &world.inv,
            Draft::new(EventKind::RunRequest, "x")
                .with_data(json!({"harness": "strix", "target": "https://a.example.com/", "needs_engagement": true})),
        )
        .await
        .unwrap_err();
    assert_eq!(forged.status(), 403);
    // A run's capability and the server decide nothing either.
    let budget = WriteBudget::new(10);
    let run = Caller::run(USER, "strix", &world.run, &world.inv, [], budget).unwrap();
    let server = Caller::server(USER, &world.inv).unwrap();
    for caller in [&run, &server] {
        let error = world
            .ledger
            .append(
                caller,
                &world.inv,
                Draft::new(EventKind::RunRequestDecided, "")
                    .with_data(json!({"request": request, "decision": "rejected"})),
            )
            .await
            .unwrap_err();
        assert_eq!(error.status(), 403);
    }
    // Nor may anyone else's caller decide it: another user does not find it.
    let bob = Caller::operator("auth0|bob").unwrap();
    let error = world
        .ledger
        .decide_run_request(
            &bob,
            &world.inv,
            &request,
            RunDecision::Reject,
            |_| async { Ok::<_, LedgerError>((String::new(), ())) },
            |()| {},
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 404);
    // And a non-operator caller of the right user is refused.
    let error = world
        .ledger
        .decide_run_request(
            &caller,
            &world.inv,
            &request,
            RunDecision::Reject,
            |_| async { Ok::<_, LedgerError>((String::new(), ())) },
            |()| {},
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 403);
    assert_eq!(
        kinds_of(&all(&world).await, EventKind::RunRequestDecided),
        0
    );
}

#[tokio::test]
async fn a_request_is_exactly_its_four_fields_and_nothing_with_authority() {
    let world = world().await;
    let analyst = analyst(&world, "ana").await;
    for field in [
        "engagement",
        "auth_file",
        "schema",
        "all_methods",
        "resume_from",
        "retest_run",
        "mantis_run",
        "finding",
        "investigation",
        "actor",
        "branch",
    ] {
        let mut args = web(1);
        args[field] = json!("x");
        assert_eq!(
            request_run(&world, &analyst, args).await,
            Err(400),
            "{field}"
        );
    }
    for target in [
        "./app",
        "../etc/passwd",
        "/workspace/app",
        "~/secrets",
        ".git",
        "file:///etc/passwd",
        " /workspace",
    ] {
        let args = json!({"harness": "imagescan", "target": target});
        assert_eq!(
            request_run(&world, &analyst, args).await,
            Err(400),
            "{target}"
        );
    }
    // At most 2,000 characters of instruction (characters, not bytes).
    let mut long = web(1);
    long["instruction"] = json!("é".repeat(2_001));
    assert_eq!(request_run(&world, &analyst, long).await, Err(400));
    let mut most = web(1);
    most["instruction"] = json!("é".repeat(2_000));
    let id = request_run(&world, &analyst, most).await.unwrap();
    let view = world
        .ledger
        .run_request(&Viewer::operator(USER).unwrap(), &world.inv, &id)
        .await
        .unwrap();
    assert_eq!(
        view.instruction.chars().count(),
        2_000,
        "the whole instruction"
    );
    // Missing or mistyped fields.
    for args in [
        json!({"target": "https://a.example.com/"}),
        json!({"harness": "strix"}),
        json!({"harness": 7, "target": "https://a.example.com/"}),
        json!({"harness": "strix", "target": "https://a.example.com/", "mode": ["deep"]}),
    ] {
        assert_eq!(request_run(&world, &analyst, args).await, Err(400));
    }
    // What the harness refuses is refused, with nothing written.
    let before = all(&world).await.len();
    let refused = json!({"harness": "strix", "target": "https://refused.example.com/"});
    assert_eq!(request_run(&world, &analyst, refused).await, Err(422));
    assert_eq!(all(&world).await.len(), before);
    // Only the one request was written.
    assert_eq!(kinds_of(&all(&world).await, EventKind::RunRequest), 1);
}

#[tokio::test]
async fn budgets_hold_across_concurrency_and_restarts() {
    let world = world().await;
    let analyst = Arc::new(analyst(&world, "ana").await);
    // Ten at once: three may wait, the rest are 429.
    let world = Arc::new(world);
    let mut tasks = Vec::new();
    for n in 0..10 {
        let (world, analyst) = (world.clone(), analyst.clone());
        tasks.push(tokio::spawn(async move {
            request_run(&world, &analyst, web(n)).await
        }));
    }
    let mut ok = Vec::new();
    for task in tasks {
        match task.await.unwrap() {
            Ok(id) => ok.push(id),
            Err(code) => assert_eq!(code, 429),
        }
    }
    assert_eq!(ok.len(), 3, "at most three undecided at once");
    // The fourth waits for a decision.
    assert_eq!(request_run(&world, &analyst, web(50)).await, Err(429));
    for id in &ok {
        decide(&world, &world.inv, id, RunDecision::Reject, "")
            .await
            .unwrap();
    }
    // Twenty calls may reach validation, refused ones included (the calls
    // the pending check refused before validating are not counted).
    let mut accepted = ok.len();
    loop {
        match request_run(&world, &analyst, web(100 + accepted)).await {
            Ok(id) => {
                decide(&world, &world.inv, &id, RunDecision::Reject, "")
                    .await
                    .unwrap();
                accepted += 1;
            }
            Err(code) => {
                assert_eq!(code, 429);
                break;
            }
        }
    }
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 20);
    assert!(accepted <= 20);
    // The 21st is refused without validating.
    assert_eq!(request_run(&world, &analyst, web(999)).await, Err(429));
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 20);
    // A restart counts from the ledger: never below the requests accepted.
    let world = Arc::try_unwrap(world).ok().unwrap();
    let World {
        fixture,
        ledger,
        inv,
        ..
    } = world;
    drop(ledger);
    let reopened = Arc::new(fixture.open().await);
    let validator = Arc::new(Harnesses::default());
    let tools =
        ToolSet::new(reopened.clone(), Arc::new(NoReports)).with_run_requests(validator.clone());
    let again = Principal::attachment(&reopened.attachment(USER, "ana").await.unwrap()).unwrap();
    for n in 0..(20 - accepted) {
        let id = tools
            .call(&again, "request_run", &web(2000 + n))
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        reopened
            .decide_run_request(
                &operator(USER),
                &inv,
                &id,
                RunDecision::Reject,
                |_| async { Ok::<_, LedgerError>((String::new(), ())) },
                |()| {},
            )
            .await
            .unwrap();
    }
    let error = tools
        .call(&again, "request_run", &web(3000))
        .await
        .unwrap_err();
    assert_eq!(error.code, 429);
    assert_eq!(validator.calls.load(Ordering::SeqCst), 20 - accepted);
}

#[tokio::test]
async fn pending_counts_survive_a_restart() {
    let world = world().await;
    let analyst = analyst(&world, "ana").await;
    for n in 0..3 {
        request_run(&world, &analyst, web(n)).await.unwrap();
    }
    let World {
        fixture, ledger, ..
    } = world;
    drop(ledger);
    let reopened = Arc::new(fixture.open().await);
    let tools = ToolSet::new(reopened.clone(), Arc::new(NoReports))
        .with_run_requests(Arc::new(Harnesses::default()));
    let again = Principal::attachment(&reopened.attachment(USER, "ana").await.unwrap()).unwrap();
    assert_eq!(
        tools
            .call(&again, "request_run", &web(9))
            .await
            .unwrap_err()
            .code,
        429
    );
}

#[tokio::test]
async fn each_request_is_decided_once() {
    let world = Arc::new(world().await);
    let analyst = analyst(&world, "ana").await;
    let first = request_run(&world, &analyst, web(1)).await.unwrap();
    let view = decide(&world, &world.inv, &first, RunDecision::Approve, &world.run)
        .await
        .unwrap();
    assert_eq!(view.state, "approved");
    assert_eq!(view.run_id.as_deref(), Some(world.run.as_str()));
    assert!(view.decided_at.is_some());
    assert_eq!(view.label.as_deref(), Some("ana (declared)"));
    // Twice, or reject after approve: 409.
    assert_eq!(
        decide(&world, &world.inv, &first, RunDecision::Approve, &world.run).await,
        Err(409)
    );
    assert_eq!(
        decide(&world, &world.inv, &first, RunDecision::Reject, "").await,
        Err(409)
    );
    // Approve after reject: 409, and the start is never called.
    let second = request_run(&world, &analyst, web(2)).await.unwrap();
    assert_eq!(
        decide(&world, &world.inv, &second, RunDecision::Reject, "")
            .await
            .unwrap()
            .state,
        "rejected"
    );
    let started = Arc::new(AtomicUsize::new(0));
    let counter = started.clone();
    let run = world.run.clone();
    let after = world
        .ledger
        .decide_run_request(
            &operator(USER),
            &world.inv,
            &second,
            RunDecision::Approve,
            |_| async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok::<_, LedgerError>((run, ()))
            },
            |()| {},
        )
        .await
        .unwrap_err();
    assert_eq!((after.status(), started.load(Ordering::SeqCst)), (409, 0));
    // Concurrent approvals: one starts a run and is recorded, the rest 409.
    let third = request_run(&world, &analyst, web(3)).await.unwrap();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let (world, third, counter) = (world.clone(), third.clone(), started.clone());
        tasks.push(tokio::spawn(async move {
            let run = world.run.clone();
            world
                .ledger
                .decide_run_request(
                    &operator(USER),
                    &world.inv,
                    &third,
                    RunDecision::Approve,
                    |_| async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok::<_, LedgerError>((run, ()))
                    },
                    |()| {},
                )
                .await
                .map(|_| ())
                .map_err(|error| error.status())
        }));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert!(results.iter().all(|r| r.is_ok() || *r == Err(409)));
    assert_eq!(started.load(Ordering::SeqCst), 1);
    let events = all(&world).await;
    assert_eq!(kinds_of(&events, EventKind::RunRequestDecided), 3);
    // A run that fails to start leaves the request pending, undecided.
    let fourth = request_run(&world, &analyst, web(4)).await.unwrap();
    let failed = world
        .ledger
        .decide_run_request(
            &operator(USER),
            &world.inv,
            &fourth,
            RunDecision::Approve,
            |_| async { Err::<(String, ()), _>(LedgerError::Invalid("could not start".into())) },
            |()| {},
        )
        .await
        .unwrap_err();
    assert_eq!(failed.status(), 400);
    let view = world
        .ledger
        .run_request(&Viewer::operator(USER).unwrap(), &world.inv, &fourth)
        .await
        .unwrap();
    assert_eq!((view.state.as_str(), view.run_id), ("pending", None));
    // A request is found only in its own investigation.
    assert_eq!(
        decide(&world, &world.other, &fourth, RunDecision::Reject, "").await,
        Err(404)
    );
}

#[tokio::test]
async fn a_detached_or_expired_attachment_or_an_older_epoch_makes_a_request_stale() {
    let world = world().await;
    let viewer = Viewer::operator(USER).unwrap();
    // Detached.
    let gone = analyst(&world, "gone").await;
    let detached = request_run(&world, &gone, web(1)).await.unwrap();
    world
        .ledger
        .detach(&operator(USER), &world.inv, "gone")
        .await
        .unwrap();
    let view = world
        .ledger
        .run_request(&viewer, &world.inv, &detached)
        .await
        .unwrap();
    assert_eq!(
        (view.state.as_str(), view.stale_reason.as_deref()),
        ("stale", Some("detached"))
    );
    assert_eq!(
        decide(
            &world,
            &world.inv,
            &detached,
            RunDecision::Approve,
            &world.run
        )
        .await,
        Err(409)
    );
    // Expired.
    let short = attach(
        &world,
        "short",
        AttachedRole::Analyst,
        Duration::from_millis(400),
    )
    .await;
    let expired = request_run(&world, &short, web(2)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let view = world
        .ledger
        .run_request(&viewer, &world.inv, &expired)
        .await
        .unwrap();
    assert_eq!(view.stale_reason.as_deref(), Some("expired"));
    assert_eq!(
        decide(
            &world,
            &world.inv,
            &expired,
            RunDecision::Approve,
            &world.run
        )
        .await,
        Err(409)
    );
    // A stale request may still be rejected, once.
    assert_eq!(
        decide(&world, &world.inv, &expired, RunDecision::Reject, "")
            .await
            .unwrap()
            .state,
        "rejected"
    );
    // An older epoch: the volume is reopened as another instance's clone.
    let live = analyst(&world, "live").await;
    let old = request_run(&world, &live, web(3)).await.unwrap();
    let World {
        fixture,
        ledger,
        inv,
        run,
        ..
    } = world;
    let epoch = ledger.internal_status().volume_epoch;
    drop(ledger);
    let mut config = fixture.config();
    config.instance_id = "vm-clone".into();
    let clone = Ledger::open(config).await.unwrap();
    clone
        .open_gate(dyson_cyber_ledger::RestoreSignal::NotApplicable)
        .await
        .unwrap();
    assert!(clone.internal_status().volume_epoch > epoch);
    let view = clone.run_request(&viewer, &inv, &old).await.unwrap();
    assert_eq!(view.stale_reason.as_deref(), Some("older_epoch"));
    let refused = clone
        .decide_run_request(
            &operator(USER),
            &inv,
            &old,
            RunDecision::Approve,
            |_| async move { Ok::<_, LedgerError>((run, ())) },
            |()| {},
        )
        .await
        .unwrap_err();
    assert_eq!(refused.status(), 409);
    // Stale requests no longer hold a pending slot: the analyst may ask
    // again in the new epoch.
    let clone = Arc::new(clone);
    let tools = ToolSet::new(clone.clone(), Arc::new(NoReports))
        .with_run_requests(Arc::new(Harnesses::default()));
    let again = Principal::attachment(&clone.attachment(USER, "live").await.unwrap()).unwrap();
    tools.call(&again, "request_run", &web(4)).await.unwrap();
}

#[tokio::test]
async fn request_state_survives_an_index_rebuild() {
    let world = world().await;
    let viewer = Viewer::operator(USER).unwrap();
    let analyst = analyst(&world, "ana").await;
    let approved = request_run(&world, &analyst, web(1)).await.unwrap();
    decide(
        &world,
        &world.inv,
        &approved,
        RunDecision::Approve,
        &world.run,
    )
    .await
    .unwrap();
    let rejected = request_run(&world, &analyst, web(2)).await.unwrap();
    decide(&world, &world.inv, &rejected, RunDecision::Reject, "")
        .await
        .unwrap();
    request_run(&world, &analyst, web(3)).await.unwrap();
    let before = world
        .ledger
        .run_requests(&viewer, &world.inv)
        .await
        .unwrap();
    assert_eq!(
        before.iter().map(|v| v.state.as_str()).collect::<Vec<_>>(),
        ["approved", "rejected", "pending"]
    );
    let World {
        fixture,
        ledger,
        inv,
        ..
    } = world;
    drop(ledger);
    fixture.remove_index();
    let reopened = fixture.open().await;
    let after = reopened.run_requests(&viewer, &inv).await.unwrap();
    assert_eq!(before, after);
    // And the decided ones stay decided.
    let error = reopened
        .decide_run_request(
            &operator(USER),
            &inv,
            &approved,
            RunDecision::Reject,
            |_| async { Ok::<_, LedgerError>((String::new(), ())) },
            |()| {},
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 409);
}

#[tokio::test]
async fn a_narrowed_attachment_takes_the_stricter_of_stamp_and_event() {
    let world = world().await;
    analyst(&world, "ana").await;
    attach(
        &world,
        "rev",
        AttachedRole::Reviewer,
        Duration::from_hours(1),
    )
    .await;
    world
        .ledger
        .attach(
            &operator(USER),
            &world.inv,
            AttachRequest {
                attachment_id: "ev".into(),
                role: AttachedRole::Analyst,
                evidence: true,
                label: None,
                lifetime: Duration::from_hours(1),
            },
        )
        .await
        .unwrap();
    let get = |id: &'static str| world.ledger.attachment(USER, id);
    // Stamp stricter than the event: the stamp wins.
    let narrowed = get("ana")
        .await
        .unwrap()
        .narrowed(AttachedRole::Reviewer, false);
    assert_eq!(narrowed.role, AttachedRole::Reviewer);
    let principal = Principal::attachment(&narrowed).unwrap();
    assert_eq!(request_run(&world, &principal, web(1)).await, Err(404));
    let narrowed = get("ev")
        .await
        .unwrap()
        .narrowed(AttachedRole::Analyst, false);
    assert!(!narrowed.evidence);
    assert!(!Principal::attachment(&narrowed).unwrap().evidence());
    // Event stricter than the stamp: the event wins.
    let narrowed = get("rev")
        .await
        .unwrap()
        .narrowed(AttachedRole::Analyst, true);
    assert_eq!(narrowed.role, AttachedRole::Reviewer);
    assert!(!narrowed.evidence);
    let principal = Principal::attachment(&narrowed).unwrap();
    assert!(!tool_names(&principal).contains("request_run"));
    // Both allow it: an analyst with evidence.
    let both = get("ev")
        .await
        .unwrap()
        .narrowed(AttachedRole::Analyst, true);
    assert_eq!((both.role, both.evidence), (AttachedRole::Analyst, true));
}

#[tokio::test]
async fn an_unknown_role_is_not_recorded() {
    let world = world().await;
    let error = world
        .ledger
        .append(
            &operator(USER),
            &world.inv,
            Draft::new(EventKind::AgentAttached, "").with_data(json!({
                "attachment_id": "x", "role": "admin", "evidence": false,
            })),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 400);
}

#[tokio::test]
async fn a_call_over_budget_is_refused_before_it_is_validated() {
    let world = world().await;
    let analyst = analyst(&world, "ana").await;
    for n in 0..3 {
        request_run(&world, &analyst, web(n)).await.unwrap();
    }
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 3);
    // Three wait for a decision: the fourth is never validated.
    for n in 3..8 {
        assert_eq!(request_run(&world, &analyst, web(n)).await, Err(429));
    }
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 3);
    // A spent write budget: refused before validating, too.
    let attachment = world.ledger.attachment(USER, "ana").await.unwrap();
    let spent = WriteBudget::new(0);
    let broke = Principal::attachment(&dyson_cyber_ledger::Attachment {
        budget: spent,
        ..attachment
    })
    .unwrap();
    let other = world
        .ledger
        .run_requests(&Viewer::operator(USER).unwrap(), &world.inv)
        .await
        .unwrap();
    for view in &other {
        decide(&world, &world.inv, &view.event_id, RunDecision::Reject, "")
            .await
            .unwrap();
    }
    assert_eq!(request_run(&world, &broke, web(9)).await, Err(429));
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn refused_validations_spend_the_budget() {
    let world = world().await;
    let analyst = analyst(&world, "ana").await;
    let refused = json!({"harness": "strix", "target": "https://refused.example.com/"});
    for _ in 0..20 {
        assert_eq!(
            request_run(&world, &analyst, refused.clone()).await,
            Err(422)
        );
    }
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 20);
    // Nothing was accepted, yet the 21st call is refused unvalidated.
    assert_eq!(request_run(&world, &analyst, web(1)).await, Err(429));
    assert_eq!(world.validator.calls.load(Ordering::SeqCst), 20);
    assert_eq!(kinds_of(&all(&world).await, EventKind::RunRequest), 0);
}

#[tokio::test]
async fn a_decision_that_cannot_be_written_undoes_the_started_run() {
    let world = world().await;
    let viewer = Viewer::operator(USER).unwrap();
    let analyst = analyst(&world, "ana").await;
    let request = request_run(&world, &analyst, web(1)).await.unwrap();
    let undone = Arc::new(std::sync::Mutex::new(Vec::new()));
    // The write fails after the run started.
    world.ledger.fail_next_decision_write();
    let seen = undone.clone();
    let run = world.run.clone();
    let error = world
        .ledger
        .decide_run_request(
            &operator(USER),
            &world.inv,
            &request,
            RunDecision::Approve,
            |_| async move { Ok::<_, LedgerError>((run.clone(), run)) },
            move |started: String| seen.lock().unwrap().push(started),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 500);
    assert_eq!(*undone.lock().unwrap(), std::slice::from_ref(&world.run));
    let view = world
        .ledger
        .run_request(&viewer, &world.inv, &request)
        .await
        .unwrap();
    assert_eq!(view.state, "pending");
    // An approval the ledger refuses to record (an unknown run) is undone too.
    let seen = undone.clone();
    let error = world
        .ledger
        .decide_run_request(
            &operator(USER),
            &world.inv,
            &request,
            RunDecision::Approve,
            |_| async { Ok::<_, LedgerError>(("f".repeat(32), "f".repeat(32))) },
            move |started: String| seen.lock().unwrap().push(started),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 400);
    assert_eq!(undone.lock().unwrap().len(), 2);
    assert_eq!(
        kinds_of(&all(&world).await, EventKind::RunRequestDecided),
        0
    );
    // Then it can still be decided once.
    decide(
        &world,
        &world.inv,
        &request,
        RunDecision::Approve,
        &world.run,
    )
    .await
    .unwrap();
}
