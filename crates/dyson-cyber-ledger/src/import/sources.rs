//! Tool-call sources: the parent agent's `events.jsonl`, Strix's
//! `agents.db`, Mantis's `sessions.db`, and nested Mantis scans.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dyson_native_history::tools::{
    CallStatus, Gap, GapReason, NativeTime, Paired, Pairer, Side, ToolCall, ToolPart,
};
use dyson_native_history::{
    BatchLimits, SkipReason, SkippedRow, actual_dir, directories, mantis, strix,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CallRecord, ImportReport, ImportTarget, Importer, RunInfo, gap_draft, label, source_key,
    tool_call_draft, unix_time,
};
use crate::error::Result;
use crate::ids::valid_id;
use crate::model::{Draft, EventKind};
use crate::viewer::Caller;

/// One open parent-agent call, carried in the cursor.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenCall {
    seq: u64,
    call_id: String,
    tool: String,
    arguments: Value,
    run_id: Option<String>,
    at: Option<f64>,
    awaiting: bool,
    declined: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionCursor {
    seq: u64,
    open: Vec<OpenCall>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct NativeCursor<C> {
    native: C,
    /// Calls seen without their result yet.
    open: Vec<ToolPart>,
}

/// A source database under a run (`<dir>/.state/<file>`), if it is a real
/// file reached through real directories.
fn state_db(dir: &Path, file: &str) -> Option<PathBuf> {
    let state = dir.join(".state");
    if !actual_dir(dir) || !actual_dir(&state) {
        return None;
    }
    let db = state.join(file);
    let meta = std::fs::symlink_metadata(&db).ok()?;
    (meta.is_file() && !meta.file_type().is_symlink()).then_some(db)
}

fn native_time(time: Option<&NativeTime>) -> Option<String> {
    match time? {
        NativeTime::Text(text) => Some(label(text, 64)),
        NativeTime::UnixSeconds(seconds) => unix_time(*seconds),
    }
}

fn status_word(status: CallStatus) -> &'static str {
    match status {
        CallStatus::Ok => "ok",
        CallStatus::Error => "error",
        CallStatus::Unpaired => "unpaired",
    }
}

fn session_label(call: &dyson_native_history::tools::NativeSession) -> String {
    [
        call.app.as_deref(),
        call.user.as_deref(),
        Some(call.session.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("/")
}

fn gap_reason(gap: &Gap, what: &str) -> String {
    match &gap.reason {
        GapReason::MissingCallId { side, name } => format!(
            "{what}: a tool {} without a call ID (row {}{}) cannot be paired",
            match side {
                Side::Call => "call",
                Side::Result => "result",
            },
            gap.row,
            name.as_deref()
                .map(|name| format!(", tool {}", label(name, 64)))
                .unwrap_or_default()
        ),
        GapReason::DuplicateCallId { call_id } => format!(
            "{what}: a second call with ID {} in one session (row {}) was not recorded",
            label(call_id, 64),
            gap.row
        ),
    }
}

fn skipped_reason(row: &SkippedRow, what: &str) -> String {
    match &row.reason {
        SkipReason::Oversize { bytes } => format!(
            "{what}: row {} ({bytes} bytes) is too large to read",
            row.row
        ),
        SkipReason::Unreadable => format!("{what}: row {} is not readable JSON", row.row),
    }
}

/// Where a native source's events go and how they are keyed.
struct Native<'a> {
    source: &'static str,
    run_id: &'a str,
    scan_id: Option<&'a str>,
    /// Source-key prefix and cursor key: `strix:<run>:<name>` and so on.
    key: String,
    what: String,
}

impl Native<'_> {
    fn call_draft(&self, call: &ToolCall) -> Draft {
        let native_session = session_label(&call.session);
        let side = if call.status == CallStatus::Unpaired
            && call.arguments.is_none()
            && call.result.is_some()
        {
            "result"
        } else {
            "call"
        };
        let key = source_key(&[&self.key, &native_session, &call.call_id, side]);
        let arguments = super::redact::parse_arguments(call.arguments.as_deref());
        let record = CallRecord {
            source: self.source,
            run_id: Some(self.run_id),
            session_id: None,
            scan_id: self.scan_id,
            native_session: Some(native_session),
            call_id: &call.call_id,
            tool: call.tool_name.as_deref().unwrap_or("unknown"),
            status: status_word(call.status),
            call_at: native_time(call.call_at.as_ref()),
            result_at: native_time(call.result_at.as_ref()),
            arguments: arguments.as_ref(),
            result: call.result.as_ref().map(|digest| {
                (
                    digest.excerpt.clone(),
                    digest.excerpt.len() as u64 != digest.size,
                    digest.size,
                    digest.sha256.clone(),
                )
            }),
        };
        tool_call_draft(&record, key)
    }

    fn gap(&self, gap: &Gap) -> Draft {
        let key = source_key(&[
            &self.key,
            "gap",
            &session_label(&gap.session),
            &gap.row.to_string(),
        ]);
        gap_draft(self.source, &gap_reason(gap, &self.what), key)
    }

    fn skipped(&self, row: &SkippedRow) -> Draft {
        let key = source_key(&[&self.key, "skipped", &row.row.to_string()]);
        gap_draft(self.source, &skipped_reason(row, &self.what), key)
    }
}

impl Importer {
    /// Import one parent-agent session's tool calls from
    /// `<sessions_root>/<session_id>/events.jsonl`, by `seq`.
    pub async fn import_session(
        &self,
        target: &ImportTarget,
        sessions_root: &Path,
        session_id: &str,
    ) -> Result<ImportReport> {
        let _serial = self.serial.lock().await;
        let mut report = ImportReport::default();
        if !valid_id(session_id) {
            report.notes.push("not a session ID".into());
            return Ok(report);
        }
        let caller = Self::importer(target, "glitch")?;
        let cursor_key = format!("glitch:{session_id}");
        let mut cursor: SessionCursor = self
            .cursor(&cursor_key)
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let path = sessions_root.join(session_id).join("events.jsonl");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                let gap = gap_draft(
                    "glitch",
                    &format!(
                        "session {session_id}: events.jsonl could not be read ({})",
                        error.kind()
                    ),
                    source_key(&["glitch", session_id, "unreadable"]),
                );
                let (added, _) = self.append(&caller, target, vec![gap]).await?;
                report.absorb(added);
                return Ok(report);
            }
        };
        let mut open: BTreeMap<String, OpenCall> = cursor
            .open
            .drain(..)
            .map(|call| (call.call_id.clone(), call))
            .collect();
        let mut drafts = Vec::new();
        let mut last = cursor.seq;
        let draft =
            |call: &OpenCall, status: &str, suffix: Option<&str>, result: Option<(&str, f64)>| {
                let mut parts = vec!["glitch", session_id];
                let seq = call.seq.to_string();
                parts.push(&seq);
                parts.push(&call.call_id);
                if let Some(suffix) = suffix {
                    parts.push(suffix);
                }
                let record = CallRecord {
                    source: "glitch",
                    run_id: call.run_id.as_deref(),
                    session_id: Some(session_id),
                    scan_id: None,
                    native_session: None,
                    call_id: &call.call_id,
                    tool: &call.tool,
                    status,
                    call_at: call.at.and_then(unix_time),
                    result_at: result.and_then(|(_, at)| unix_time(at)),
                    arguments: Some(&call.arguments),
                    result: result.map(|(text, _)| {
                        let digest = dyson_native_history::tools::ResultDigest::of(text, false);
                        (
                            text.to_owned(),
                            digest.excerpt.len() < text.len(),
                            digest.size,
                            digest.sha256,
                        )
                    }),
                };
                tool_call_draft(&record, source_key(&parts))
            };
        for line in text.lines() {
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                // A torn last line: read again next time.
                break;
            };
            let Some(seq) = event["seq"].as_u64() else {
                continue;
            };
            if seq <= cursor.seq {
                continue;
            }
            last = seq;
            let at = event["at"].as_f64();
            let call_id = event["call_id"].as_str().unwrap_or_default().to_owned();
            match event["type"].as_str() {
                Some("tool_call") if !call_id.is_empty() => {
                    if let Some(previous) = open.remove(&call_id) {
                        drafts.push(draft(&previous, "interrupted", None, None));
                    }
                    open.insert(
                        call_id.clone(),
                        OpenCall {
                            seq,
                            call_id,
                            tool: event["tool"].as_str().unwrap_or("unknown").to_owned(),
                            arguments: event["arguments"].clone(),
                            run_id: None,
                            at,
                            awaiting: false,
                            declined: false,
                        },
                    );
                }
                Some("tool_run") => {
                    if let Some(call) = open.get_mut(&call_id) {
                        call.run_id = event["run_id"]
                            .as_str()
                            .filter(|id| valid_id(id))
                            .map(str::to_owned);
                    }
                }
                Some("approval_request") => {
                    if let Some(call) = open.get_mut(&call_id) {
                        call.awaiting = true;
                        drafts.push(draft(call, "awaiting_approval", Some("awaiting"), None));
                    }
                }
                Some("approval") => {
                    if let Some(call) = open.get_mut(&call_id) {
                        call.awaiting = false;
                        call.declined = event["granted"] == json!(false);
                    }
                }
                Some("tool_result") => {
                    if let Some(call) = open.remove(&call_id) {
                        let status = if event["ok"] == json!(true) {
                            "ok"
                        } else if call.declined {
                            "refused"
                        } else {
                            "error"
                        };
                        let summary = event["summary"].as_str().unwrap_or_default();
                        drafts.push(draft(
                            &call,
                            status,
                            None,
                            Some((summary, at.unwrap_or_default())),
                        ));
                    }
                }
                Some("stopped" | "error") => {
                    for (_, call) in std::mem::take(&mut open) {
                        drafts.push(draft(&call, "interrupted", None, None));
                    }
                }
                _ => {}
            }
        }
        let (added, _) = self.append(&caller, target, drafts).await?;
        report.absorb(added);
        let cursor = SessionCursor {
            seq: last,
            open: open.into_values().collect(),
        };
        self.set_cursor(&cursor_key, serde_json::to_value(cursor)?)?;
        Ok(report)
    }

    /// Import a run's native tool calls: Strix (`strix_runs/*/.state/agents.db`),
    /// Mantis (`.state/sessions.db`) and nested Mantis scans
    /// (`mantis-scans/<scan>/.state/sessions.db`, linked with `scan_linked`).
    /// With `finished`, calls still open are closed as `unpaired` and a
    /// missing history is a `capture_gap`.
    pub async fn import_run_tools(
        &self,
        target: &ImportTarget,
        run: &RunInfo,
        finished: bool,
    ) -> Result<ImportReport> {
        let _serial = self.serial.lock().await;
        self.run_tools(target, run, finished).await
    }

    pub(crate) async fn run_tools(
        &self,
        target: &ImportTarget,
        run: &RunInfo,
        finished: bool,
    ) -> Result<ImportReport> {
        let mut report = ImportReport::default();
        if !valid_id(&run.id) {
            report.notes.push("not a run ID".into());
            return Ok(report);
        }
        let mut found = false;
        let strix_root = run.dir.join("strix_runs");
        if actual_dir(&strix_root) {
            for dir in directories(&strix_root) {
                let Some(name) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                    continue;
                };
                let Some(db) = state_db(&dir, "agents.db") else {
                    continue;
                };
                found = true;
                let native = Native {
                    source: "strix",
                    run_id: &run.id,
                    scan_id: None,
                    key: format!("strix:{}:{}", run.id, label(&name, 64)),
                    what: format!("Strix history {} of run {}", label(&name, 64), run.id),
                };
                report.absorb(self.strix(target, &native, &db, finished).await?);
            }
        }
        if let Some(db) = state_db(&run.dir, "sessions.db") {
            found = true;
            let native = Native {
                source: "mantis",
                run_id: &run.id,
                scan_id: None,
                key: format!("mantis:{}", run.id),
                what: format!("Mantis history of run {}", run.id),
            };
            report.absorb(self.mantis(target, &native, &db, finished).await?);
        }
        let scans = run.dir.join("mantis-scans");
        if actual_dir(&scans) {
            for dir in directories(&scans) {
                let Some(scan_id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                else {
                    continue;
                };
                let Some(db) = state_db(&dir, "sessions.db") else {
                    continue;
                };
                report.absorb(self.link_scan(target, &run.id, &scan_id).await?);
                let native = Native {
                    source: "mantis",
                    run_id: &run.id,
                    scan_id: Some(&scan_id),
                    key: format!("mantis:{}:scan:{scan_id}", run.id),
                    what: format!("nested Mantis scan {scan_id} of run {}", run.id),
                };
                report.absorb(self.mantis(target, &native, &db, finished).await?);
            }
        }
        if finished && !found && matches!(run.harness.as_str(), "strix" | "mantis") {
            let caller = Self::importer(target, &run.harness)?;
            let gap = gap_draft(
                &run.harness,
                &format!(
                    "No {} history was found for run {} (not on this VM, or never written)",
                    run.harness, run.id
                ),
                source_key(&[&run.harness, &run.id, "missing"]),
            );
            let (added, _) = self.append(&caller, target, vec![gap]).await?;
            report.absorb(added);
        }
        Ok(report)
    }

    async fn link_scan(
        &self,
        target: &ImportTarget,
        run_id: &str,
        scan_id: &str,
    ) -> Result<ImportReport> {
        let mut report = ImportReport::default();
        if scan_id.len() > 64
            || !scan_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            report.notes.push(format!(
                "scan directory {} is not a scan ID",
                label(scan_id, 64)
            ));
            return Ok(report);
        }
        let server = Caller::server(&target.user_id, &target.investigation)?;
        let draft = Draft::new(EventKind::ScanLinked, "")
            .with_data(json!({"run_id": run_id, "scan_id": scan_id}))
            .with_idempotency_key(source_key(&["scan_linked", run_id, scan_id]));
        self.ledger
            .append(&server, &target.investigation, draft)
            .await?;
        Ok(report)
    }

    /// Feed calls into the run's tool-event allowance; past it, one gap.
    async fn emit(
        &self,
        caller: &Caller,
        target: &ImportTarget,
        native: &Native<'_>,
        mut drafts: Vec<Draft>,
    ) -> Result<ImportReport> {
        let calls = drafts
            .iter()
            .filter(|draft| draft.kind == EventKind::ToolCall)
            .count() as u64;
        if calls > 0 {
            let used = self.tool_events(target, native.run_id).await?;
            let room = self.limits.tool_events_per_run.saturating_sub(used);
            if calls > room {
                let mut kept = 0;
                drafts.retain(|draft| {
                    if draft.kind != EventKind::ToolCall {
                        return true;
                    }
                    kept += 1;
                    kept <= room
                });
                drafts.push(gap_draft(
                    native.source,
                    &format!(
                        "Run {} reached {} tool events; later calls are not recorded",
                        native.run_id, self.limits.tool_events_per_run
                    ),
                    source_key(&[native.source, native.run_id, "limit"]),
                ));
            }
        }
        let (report, _) = self.append(caller, target, drafts).await?;
        Ok(report)
    }

    fn limits(&self) -> BatchLimits {
        BatchLimits {
            max_rows: self.limits.rows_per_batch,
            ..BatchLimits::default()
        }
    }

    async fn strix(
        &self,
        target: &ImportTarget,
        native: &Native<'_>,
        db: &Path,
        finished: bool,
    ) -> Result<ImportReport> {
        let caller = Self::importer(target, "strix")?;
        let mut cursor: NativeCursor<strix::StrixCursor> = self
            .cursor(&native.key)
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let mut report = ImportReport::default();
        let mut pairer = Pairer::new();
        for part in cursor.open.drain(..) {
            let _ = pairer.push(part);
        }
        loop {
            let batch = match strix::read_batch(db, cursor.native, self.limits()).await {
                Ok(batch) => batch,
                Err(error) => {
                    let gap = gap_draft(
                        "strix",
                        &format!(
                            "{}: the history could not be read ({})",
                            native.what,
                            label(&error.to_string(), 200)
                        ),
                        source_key(&[&native.key, "unreadable"]),
                    );
                    report.absorb(self.emit(&caller, target, native, vec![gap]).await?);
                    return Ok(report);
                }
            };
            let mut drafts: Vec<Draft> = batch
                .skipped
                .iter()
                .map(|row| native.skipped(row))
                .collect();
            for row in &batch.rows {
                let extracted = strix::tool_parts(row);
                drafts.extend(extracted.gaps.iter().map(|gap| native.gap(gap)));
                for part in extracted.parts {
                    match pairer.push(part) {
                        Paired::Opened => {}
                        Paired::Done(call) => drafts.push(native.call_draft(&call)),
                        Paired::Gap(gap) => drafts.push(native.gap(&gap)),
                    }
                }
            }
            let more = batch.more;
            if finished && !more {
                drafts.extend(
                    pairer
                        .drain_unpaired()
                        .iter()
                        .map(|call| native.call_draft(call)),
                );
            }
            report.absorb(self.emit(&caller, target, native, drafts).await?);
            cursor.native = batch.next;
            cursor.open = pairer.open_calls().cloned().collect();
            self.set_cursor(&native.key, serde_json::to_value(&cursor)?)?;
            if !more {
                return Ok(report);
            }
        }
    }

    async fn mantis(
        &self,
        target: &ImportTarget,
        native: &Native<'_>,
        db: &Path,
        finished: bool,
    ) -> Result<ImportReport> {
        let caller = Self::importer(target, "mantis")?;
        let mut cursor: NativeCursor<mantis::MantisCursor> = self
            .cursor(&native.key)
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let mut report = ImportReport::default();
        let mut pairer = Pairer::new();
        for part in cursor.open.drain(..) {
            let _ = pairer.push(part);
        }
        loop {
            let batch = match mantis::read_batch(db, cursor.native, self.limits()).await {
                Ok(batch) => batch,
                Err(error) => {
                    let gap = gap_draft(
                        "mantis",
                        &format!(
                            "{}: the history could not be read ({})",
                            native.what,
                            label(&error.to_string(), 200)
                        ),
                        source_key(&[&native.key, "unreadable"]),
                    );
                    report.absorb(self.emit(&caller, target, native, vec![gap]).await?);
                    return Ok(report);
                }
            };
            let mut drafts: Vec<Draft> = batch
                .skipped
                .iter()
                .map(|row| native.skipped(row))
                .collect();
            for row in &batch.rows {
                let extracted = mantis::tool_parts(row);
                drafts.extend(extracted.gaps.iter().map(|gap| native.gap(gap)));
                for part in extracted.parts {
                    match pairer.push(part) {
                        Paired::Opened => {}
                        Paired::Done(call) => drafts.push(native.call_draft(&call)),
                        Paired::Gap(gap) => drafts.push(native.gap(&gap)),
                    }
                }
            }
            let more = batch.more;
            if finished && !more {
                drafts.extend(
                    pairer
                        .drain_unpaired()
                        .iter()
                        .map(|call| native.call_draft(call)),
                );
            }
            report.absorb(self.emit(&caller, target, native, drafts).await?);
            cursor.native = batch.next;
            cursor.open = pairer.open_calls().cloned().collect();
            self.set_cursor(&native.key, serde_json::to_value(&cursor)?)?;
            if !more {
                return Ok(report);
            }
        }
    }
}
