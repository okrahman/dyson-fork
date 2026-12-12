//! Inspect or quiesce active turns during a fleet operation.
use super::{HttpState, Resp, authorize_configure, json_ok, json_status};
use hyper::{Request, StatusCode};

pub(in super::super) async fn get_idle(
    req: Request<hyper::body::Incoming>,
    state: &HttpState,
) -> Resp {
    if let Some(resp) = authorize_configure(req.headers(), state).await {
        return resp;
    }
    let in_flight = state.in_flight_chats().await;
    let (active_cyber_runs, attached_terminals) = state
        .cyber
        .as_ref()
        .map_or((0, 0), |c| (c.active_runs(), c.attached_terminals()));
    let idle = in_flight == 0 && active_cyber_runs == 0 && attached_terminals == 0;
    json_ok(&serde_json::json!({
        "ok": true,
        "idle": idle,
        "in_flight_chats": in_flight,
        "active_cyber_runs": active_cyber_runs,
        "attached_terminals": attached_terminals,
        "quiesced": state.is_quiesced(),
    }))
}

pub(in super::super) async fn post_state_flush(
    req: Request<hyper::body::Incoming>,
    state: &HttpState,
) -> Resp {
    if let Some(resp) = authorize_configure(req.headers(), state).await {
        return resp;
    }
    let result = crate::swarm_state_sync::flush().await;
    if let Some(cyber) = &state.cyber {
        cyber.ledger.sync_mirror_now().await;
    }
    json_ok(&serde_json::json!({
        "ok": true,
        "configured": result.configured,
        "pushed": result.pushed,
        "failed": result.failed,
        "diverged": result.diverged,
        "fully_mirrored": result.fully_mirrored,
    }))
}

pub(in super::super) async fn post_quiesce(
    req: Request<hyper::body::Incoming>,
    state: &HttpState,
) -> Resp {
    if let Some(resp) = authorize_configure(req.headers(), state).await {
        return resp;
    }
    let in_flight = state.try_quiesce().await;
    if in_flight != 0 {
        return json_status(
            StatusCode::CONFLICT,
            &serde_json::json!({
                "ok": false,
                "idle": false,
                "in_flight_chats": in_flight,
                "quiesced": false,
            }),
        );
    }
    json_ok(&serde_json::json!({
        "ok": true,
        "idle": true,
        "in_flight_chats": 0,
        "quiesced": true,
    }))
}

pub(in super::super) async fn post_unquiesce(
    req: Request<hyper::body::Incoming>,
    state: &HttpState,
) -> Resp {
    if let Some(resp) = authorize_configure(req.headers(), state).await {
        return resp;
    }
    state.unquiesce();
    json_ok(&serde_json::json!({
        "ok": true,
        "quiesced": false,
    }))
}
