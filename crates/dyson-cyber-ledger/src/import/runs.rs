//! Runs: linking at start (with target seeding), and at run end the
//! findings file, a summary observation and the retest verdict.

use std::path::Path;

use serde_json::{Value, json};

use super::{ImportReport, ImportTarget, Importer, RunInfo, gap_draft, label, source_key};
use crate::error::{LedgerError, Result};
use crate::model::{Draft, Event, EventKind, Ref};
use crate::targets::{RunDescription, handoff_proposal, seed_run};
use crate::viewer::Caller;

/// Mirrors `deploy/glitch/mantis-launch.py` `SUPPRESSED`.
const SUPPRESSED: [&str; 6] = [
    "false_positive",
    "non_viable",
    "sample_or_test",
    "duplicate_merged",
    "reported",
    "archived",
];
/// Findings files larger than this are not read (a capture gap says so).
const MAX_FINDINGS_FILE: u64 = 8 * 1024 * 1024;

/// A finding from a run's findings file, keyed as the Glitch UI and
/// `strix-launch.py` `run_findings` key it.
struct FileFinding {
    native_id: String,
    title: String,
    severity: String,
    location: String,
}

fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Mantis `mantis/findings.jsonl` then `glitch-findings.json`, with ids
/// `m<n>` / `g<n>` by position when a finding has none (`<n>` counts every
/// finding listed before it, as `run_findings` does).
fn findings(dir: &Path) -> std::result::Result<Vec<FileFinding>, String> {
    let mut out = Vec::new();
    let mut position = 0usize;
    let read = |path: &Path| -> std::result::Result<Option<String>, String> {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return Ok(None);
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        if meta.len() > MAX_FINDINGS_FILE {
            return Err(format!("{} is larger than 8 MiB", path.display()));
        }
        std::fs::read(path)
            .map(|bytes| Some(String::from_utf8_lossy(&bytes).into_owned()))
            .map_err(|error| format!("{} could not be read ({})", path.display(), error.kind()))
    };
    if let Some(body) = read(&dir.join("mantis").join("findings.jsonl"))? {
        for line in body.lines() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if !(value.is_object() || value.is_array()) {
                continue;
            }
            let value = if value.is_object() { value } else { json!({}) };
            position += 1;
            let id = text(&value, "id");
            let native_id = if id.is_empty() {
                format!("m{position}")
            } else {
                id
            };
            if SUPPRESSED.contains(&text(&value, "status").to_lowercase().as_str()) {
                continue;
            }
            let where_ = text(&value, "filepath");
            out.push(FileFinding {
                native_id,
                title: text(&value, "title"),
                severity: text(&value, "severity"),
                location: where_,
            });
        }
    }
    if let Some(body) = read(&dir.join("glitch-findings.json"))? {
        let value: Value = serde_json::from_str(&body)
            .map_err(|_| "glitch-findings.json is not JSON".to_owned())?;
        for item in value
            .get("findings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !item.is_object() {
                continue;
            }
            position += 1;
            let id = text(item, "id");
            out.push(FileFinding {
                native_id: if id.is_empty() {
                    format!("g{position}")
                } else {
                    id
                },
                title: text(item, "title"),
                severity: text(item, "severity"),
                location: text(item, "location"),
            });
        }
    }
    Ok(out)
}

fn plain(text: &str, max: usize) -> String {
    let cleaned: String = text.chars().filter(|c| !c.is_control()).take(max).collect();
    cleaned.trim().to_owned()
}

fn importer_source(harness: &str) -> &str {
    if crate::model::valid_harness(harness) {
        harness
    } else {
        "glitch"
    }
}

impl Importer {
    /// Link a run to its investigation when it starts (`run_linked`, by the
    /// server), tagged with the direct identities it seeds. A Strix run
    /// handed a Mantis run (`params.mantis_run`) also gets a proposed
    /// `source_repository` relation; `handoff` is that Mantis run.
    pub async fn link_run(
        &self,
        target: &ImportTarget,
        run: &RunInfo,
        handoff: Option<&RunInfo>,
    ) -> Result<Event> {
        let importer = Self::importer(target, "glitch")?;
        let description = RunDescription {
            harness: &run.harness,
            target: &run.target,
            params: &run.params,
        };
        let mut refs = Vec::new();
        for seed in seed_run(&description) {
            let display = plain(&seed.display, 256);
            let display = if display.is_empty() {
                seed.key.value.clone()
            } else {
                display
            };
            let id = self
                .ledger
                .ensure_target(&importer, &target.investigation, &seed.key, &display)
                .await?;
            let mut tag = Ref::target(id);
            tag.version = seed
                .attrs
                .version
                .as_deref()
                .map(|v| plain(v, 128))
                .filter(|v| !v.is_empty());
            tag.branch = seed
                .attrs
                .branch
                .as_deref()
                .map(|v| plain(v, 128))
                .filter(|v| !v.is_empty());
            tag.commit = seed
                .attrs
                .commit
                .as_deref()
                .map(|v| plain(v, 128))
                .filter(|v| !v.is_empty());
            refs.push(tag);
        }
        let server = Caller::server(&target.user_id, &target.investigation)?;
        let mut draft = Draft::new(EventKind::RunLinked, "")
            .with_data(json!({"run_id": run.id}))
            .with_idempotency_key(source_key(&["run_linked", &run.id]));
        draft.refs = refs;
        let linked = self
            .ledger
            .append(&server, &target.investigation, draft)
            .await?;
        if let Some(mantis) = handoff
            && run.params.get("mantis_run").and_then(Value::as_str) == Some(mantis.id.as_str())
            && let Some((from, to)) = handoff_proposal(
                &description,
                &RunDescription {
                    harness: &mantis.harness,
                    target: &mantis.target,
                    params: &mantis.params,
                },
            )
        {
            let from_id = self
                .ledger
                .ensure_target(&importer, &target.investigation, &from.key, &from.key.value)
                .await?;
            let to_id = self
                .ledger
                .ensure_target(&importer, &target.investigation, &to.key, &to.key.value)
                .await?;
            let proposal = Draft::new(EventKind::TargetRelation, "")
                .with_data(json!({
                    "relation": "source_repository", "from": from_id, "to": to_id,
                    "state": "proposed", "run_id": run.id,
                }))
                .with_source_key(source_key(&["handoff", &run.id, &mantis.id]));
            self.ledger
                .append(&importer, &target.investigation, proposal)
                .await?;
        }
        Ok(linked)
    }

    /// Everything a finished run leaves: its tool calls (open ones closed
    /// as `unpaired`), candidate findings from its findings file, the
    /// retest verdict if any, and one summary observation.
    pub async fn import_run_end(
        &self,
        target: &ImportTarget,
        run: &RunInfo,
    ) -> Result<ImportReport> {
        let _serial = self.serial.lock().await;
        let mut report = self.run_tools(target, run, true).await?;
        report.absorb(self.run_findings(target, run).await?);
        report.absorb(self.retest(target, run).await?);
        let source = importer_source(&run.harness);
        let caller = Self::importer(target, source)?;
        let created: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE inv = ? AND kind = 'finding_created'
               AND json_extract(line, '$.data.run_id') = ?",
        )
        .bind(&target.investigation)
        .bind(&run.id)
        .fetch_one(&self.ledger.index.pool)
        .await?;
        let body = format!(
            "{} run {} on {} ended{}; {} candidate finding(s) on the board.",
            label(&run.harness, 32),
            run.id,
            plain(&run.target, 200),
            run.status
                .as_deref()
                .map(|status| format!(" as {}", label(status, 32)))
                .unwrap_or_default(),
            created
        );
        let summary = Draft::new(EventKind::Observation, super::redact::scrub(&body))
            .with_ref(Ref::run(&run.id))
            .with_source_key(source_key(&["summary", &run.id]));
        let (added, _) = self.append(&caller, target, vec![summary]).await?;
        report.absorb(added);
        Ok(report)
    }

    async fn run_findings(&self, target: &ImportTarget, run: &RunInfo) -> Result<ImportReport> {
        let source = importer_source(&run.harness);
        let caller = Self::importer(target, source)?;
        let listed = match findings(&run.dir) {
            Ok(listed) => listed,
            Err(reason) => {
                let gap = gap_draft(
                    source,
                    &format!("run {}: {}", run.id, label(&reason, 400)),
                    source_key(&["findings", &run.id, "unreadable"]),
                );
                let (report, _) = self.append(&caller, target, vec![gap]).await?;
                return Ok(report);
            }
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut drafts = Vec::new();
        for finding in listed {
            let native_id = plain(&finding.native_id, 128);
            if native_id.is_empty() || !seen.insert(native_id.clone()) {
                continue;
            }
            let title = {
                let title = plain(&super::redact::scrub(&finding.title), 512);
                if title.is_empty() {
                    "Untitled finding".to_owned()
                } else {
                    title
                }
            };
            let body = plain(
                &super::redact::scrub(&format!(
                    "{} {}",
                    if finding.severity.is_empty() {
                        "unrated"
                    } else {
                        &finding.severity
                    },
                    finding.location
                )),
                500,
            );
            drafts.push(
                Draft::new(EventKind::FindingCreated, body)
                    .with_data(json!({"run_id": run.id, "native_id": native_id, "title": title}))
                    .with_source_key(source_key(&["finding", &run.id, &native_id])),
            );
        }
        let (report, _) = self.append(&caller, target, drafts).await?;
        Ok(report)
    }

    /// A Strix retest's `retest.json`: `still_open` proposes `reproduced`,
    /// `fixed` proposes `not_reproduced`, anything else proposes nothing.
    /// Never a status in force.
    pub async fn import_retest(
        &self,
        target: &ImportTarget,
        run: &RunInfo,
    ) -> Result<ImportReport> {
        let _serial = self.serial.lock().await;
        self.retest(target, run).await
    }

    async fn retest(&self, target: &ImportTarget, run: &RunInfo) -> Result<ImportReport> {
        let mut report = ImportReport::default();
        let path = run.dir.join("retest.json");
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return Ok(report);
        };
        if !meta.is_file() || meta.len() > 64 * 1024 {
            report
                .notes
                .push("retest.json is not a small regular file".into());
            return Ok(report);
        }
        let Some(record) = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            report.notes.push("retest.json is not JSON".into());
            return Ok(report);
        };
        let status = match record["verdict"].as_str() {
            Some("still_open") => "reproduced",
            Some("fixed") => "not_reproduced",
            _ => {
                report
                    .notes
                    .push("the retest verdict proposes nothing".into());
                return Ok(report);
            }
        };
        let (Some(source_run), Some(native)) =
            (record["source_run"].as_str(), record["finding"].as_str())
        else {
            report.notes.push("retest.json names no finding".into());
            return Ok(report);
        };
        let user_key = crate::ids::user_key(&target.user_id);
        let Some(finding) = self
            .ledger
            .index
            .finding_by_key(&user_key, &target.investigation, source_run, native)
            .await?
        else {
            report
                .notes
                .push("the retested finding is not in this investigation".into());
            return Ok(report);
        };
        let caller = Self::importer(target, "strix")?;
        let summary = plain(
            &super::redact::scrub(record["summary"].as_str().unwrap_or_default()),
            2000,
        );
        let draft = Draft::new(
            EventKind::FindingStatusProposed,
            format!(
                "Retest verdict: {}. {summary}",
                record["verdict"].as_str().unwrap_or_default()
            ),
        )
        .with_data(json!({"finding": finding, "status": status}))
        .with_ref(Ref::run(&run.id))
        .with_source_key(source_key(&["retest", &run.id]));
        match self.append(&caller, target, vec![draft]).await {
            Ok((added, _)) => report.absorb(added),
            Err(LedgerError::Invalid(message)) => report.notes.push(message),
            Err(error) => return Err(error),
        }
        Ok(report)
    }
}
