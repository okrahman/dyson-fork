//! `GET /api/investigations/{id}/tool-calls/{event_id}/native`: one tool
//! call read from the record it was imported from, read-only, as plain
//! text of at most [`super::NATIVE_MAX`] bytes.
//!
//! - `glitch`: the session's `events.jsonl` lines for that call.
//! - `strix`: the `agent_messages` rows of `<run>/strix_runs/*/.state/agents.db`
//!   holding that call ID in that agent session.
//! - `mantis`: the ADK events of `<run>/.state/sessions.db` (or of a nested
//!   scan's) with a part of that call ID in that session.
//!
//! The databases are read through `dyson-native-history` (read-only,
//! `query_only`, no symlinks). `.state/` is not mirrored, so after a VM
//! replacement the answer is "source not on this VM", naming the `chats`
//! mirror path where the sidecar's projection of that history lives.

use std::path::{Path, PathBuf};

use dyson_cyber_ledger::Event;
use dyson_native_history::{BatchLimits, actual_dir, directories, mantis, strix};
use serde_json::{Value, json};

use super::{NATIVE_MAX, Refusal, sha256_hex};
use crate::runs::{Runs, valid_id};

/// Batches read from one database at most (each at most 1,000 rows).
const MAX_BATCHES: usize = 200;

fn field<'a>(event: &'a Event, key: &str) -> Option<&'a str> {
    event.data.get(key).and_then(Value::as_str)
}

/// A value the importer recorded as a hash (`h:<32 hex>`) because the
/// original was too long or not plain: it cannot be matched.
fn hashed(value: &str) -> bool {
    value
        .strip_prefix("h:")
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `<dir>/.state/<file>` when both are real (no symlink).
fn state_db(dir: &Path, file: &str) -> Option<PathBuf> {
    let state = dir.join(".state");
    if !actual_dir(dir) || !actual_dir(&state) {
        return None;
    }
    let db = state.join(file);
    let meta = std::fs::symlink_metadata(&db).ok()?;
    (meta.is_file() && !meta.file_type().is_symlink()).then_some(db)
}

/// The run directory relative to the workspace (`kb/testing/<run>`).
fn relative(runs: &Runs, run: &str) -> Option<String> {
    let dir = runs.directory(run).ok()?;
    let workspace = dir.parent()?.parent()?.parent()?;
    Some(
        dir.strip_prefix(workspace)
            .ok()?
            .to_string_lossy()
            .into_owned(),
    )
}

fn gone(mirror: Option<String>) -> Refusal {
    Refusal {
        status: 404,
        message: "source not on this VM".into(),
        extra: Some(json!({"mirror_path": mirror})),
    }
}

/// Collected text, cut at [`NATIVE_MAX`] bytes on a character boundary.
struct Text(String);

impl Text {
    fn push(&mut self, block: &str) -> bool {
        if self.0.len() >= NATIVE_MAX {
            return false;
        }
        self.0.push_str(block);
        self.0.push('\n');
        if self.0.len() > NATIVE_MAX {
            let mut end = NATIVE_MAX;
            while !self.0.is_char_boundary(end) {
                end -= 1;
            }
            self.0.truncate(end);
            self.0.push_str("\n[truncated at 64 KiB]\n");
            return false;
        }
        true
    }
}

pub(super) async fn read(runs: &Runs, sessions: &Path, event: &Event) -> Result<String, Refusal> {
    let source = field(event, "source").unwrap_or_default();
    let call_id = field(event, "call_id").unwrap_or_default();
    if call_id.is_empty() || hashed(call_id) {
        return Err(Refusal::new(
            404,
            "This call's ID was too long to record, so it cannot be found in its source",
        ));
    }
    let header = format!(
        "source: {source}\ncall: {call_id}\ntool: {}\n\n",
        field(event, "tool").unwrap_or("unknown")
    );
    let mut text = Text(header);
    let found = match source {
        "glitch" => glitch(sessions, event, call_id, &mut text)?,
        "strix" => strix_call(runs, event, call_id, &mut text).await?,
        "mantis" => mantis_call(runs, event, call_id, &mut text).await?,
        _ => return Err(Refusal::new(404, "Unknown source")),
    };
    if !found {
        return Err(Refusal::new(404, "The call is no longer in its source"));
    }
    Ok(text.0)
}

/// The parent agent's own record of the call.
fn glitch(sessions: &Path, event: &Event, call_id: &str, text: &mut Text) -> Result<bool, Refusal> {
    let session = field(event, "session_id")
        .filter(|id| valid_id(id))
        .ok_or_else(Refusal::not_found)?;
    let path = sessions.join(session).join("events.jsonl");
    let Ok(body) = std::fs::read_to_string(&path) else {
        return Err(gone(Some(format!(
            "workspace/kb/glitch/{session}/events.jsonl"
        ))));
    };
    let mut found = false;
    for line in body.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record["call_id"].as_str() == Some(call_id) {
            found = true;
            let pretty = serde_json::to_string_pretty(&record).unwrap_or_default();
            if !text.push(&pretty) {
                break;
            }
        }
    }
    Ok(found)
}

async fn strix_call(
    runs: &Runs,
    event: &Event,
    call_id: &str,
    text: &mut Text,
) -> Result<bool, Refusal> {
    let run = field(event, "run_id")
        .filter(|id| valid_id(id))
        .ok_or_else(Refusal::not_found)?;
    let session = field(event, "native_session").filter(|s| !hashed(s));
    let dir = runs.directory(run).map_err(|_| Refusal::not_found())?;
    let roots = dir.join("strix_runs");
    let databases: Vec<PathBuf> = if actual_dir(&roots) {
        directories(&roots)
            .iter()
            .filter_map(|d| state_db(d, "agents.db"))
            .collect()
    } else {
        Vec::new()
    };
    if databases.is_empty() {
        let mirror = relative(runs, run)
            .map(|r| format!("chats/strix/{}_strix_runs_*/", r.replace('/', "_")));
        return Err(gone(mirror));
    }
    let mut found = false;
    for db in databases {
        let mut cursor = strix::StrixCursor::default();
        for _ in 0..MAX_BATCHES {
            let batch = strix::read_batch(&db, cursor, BatchLimits::default())
                .await
                .map_err(|_| Refusal::new(500, "The Strix history could not be read"))?;
            for row in &batch.rows {
                let matches = strix::tool_parts(row).parts.iter().any(|part| {
                    part.call_id == call_id && session.is_none_or(|s| s == part.session.session)
                });
                if matches {
                    found = true;
                    let block = json!({"row": row.id, "session": row.session_id, "created_at": row.created_at, "item": row.item});
                    if !text.push(&serde_json::to_string_pretty(&block).unwrap_or_default()) {
                        return Ok(true);
                    }
                }
            }
            cursor = batch.next;
            if !batch.more {
                break;
            }
        }
    }
    Ok(found)
}

async fn mantis_call(
    runs: &Runs,
    event: &Event,
    call_id: &str,
    text: &mut Text,
) -> Result<bool, Refusal> {
    let run = field(event, "run_id")
        .filter(|id| valid_id(id))
        .ok_or_else(Refusal::not_found)?;
    let session = field(event, "native_session").filter(|s| !hashed(s));
    let dir = runs.directory(run).map_err(|_| Refusal::not_found())?;
    let scan = field(event, "scan_id");
    let db = match scan {
        Some(scan) if !scan.contains('/') && !scan.starts_with('.') => {
            let scans = dir.join("mantis-scans");
            actual_dir(&scans)
                .then(|| state_db(&scans.join(scan), "sessions.db"))
                .flatten()
        }
        Some(_) => None,
        None => state_db(&dir, "sessions.db"),
    };
    let Some(db) = db else {
        // Nested scans are not projected by the sidecar.
        let mirror = scan
            .is_none()
            .then(|| relative(runs, run).map(|r| format!("chats/mantis/run-{}/", sha256_hex(&r))))
            .flatten();
        return Err(gone(mirror));
    };
    let mut found = false;
    let mut cursor = mantis::MantisCursor::default();
    for _ in 0..MAX_BATCHES {
        let batch = mantis::read_batch(&db, cursor, BatchLimits::default())
            .await
            .map_err(|_| Refusal::new(500, "The Mantis history could not be read"))?;
        for row in &batch.rows {
            let matches = mantis::tool_parts(row).parts.iter().any(|part| {
                let label = [
                    part.session.app.as_deref(),
                    part.session.user.as_deref(),
                    Some(part.session.session.as_str()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("/");
                part.call_id == call_id && session.is_none_or(|s| s == label)
            });
            if matches {
                found = true;
                let block = json!({"rowid": row.rowid, "event_id": row.event_id, "session": row.session_id, "timestamp": row.timestamp, "event": row.event});
                if !text.push(&serde_json::to_string_pretty(&block).unwrap_or_default()) {
                    return Ok(true);
                }
            }
        }
        cursor = batch.next;
        if !batch.more {
            break;
        }
    }
    Ok(found)
}
