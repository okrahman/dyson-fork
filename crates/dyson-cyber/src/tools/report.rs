//! Report: one engagement report from the findings of several finished
//! runs, triaged, deduplicated across tools and ordered by severity. The
//! pinned launcher (`/usr/local/bin/glitch-report`,
//! deploy/glitch/report-launch.py) reads the named runs beside its
//! own run directory, merges their findings, asks `swarm-cyber` to group
//! them (falling back to a deterministic merge without it) and writes
//! `report.md`, `report.json` and `glitch-findings.json`.
//!
//! The harness cannot read run records here: it checks only the shape of
//! the run ids; the launcher checks each run exists, has finished and is
//! not itself a report. No run ids means every finished run with findings,
//! newest 20, resolved by the launcher. A report sends no traffic to any
//! target, so it needs no engagement boundary.

use serde_json::{Value, json};

use super::{AgentTool, Harness, Launch, RunStatus, text_field};
use crate::runs::valid_id;

const LAUNCHER: &str = "/usr/local/bin/glitch-report";
/// Runs one report may cover (the launcher's `MAX_RUNS`).
pub(crate) const MAX_RUNS: usize = 20;
const MAX_TITLE: usize = 200;

pub struct Report;

/// The `runs` field: absent, null or empty is "every finished run with
/// findings"; otherwise 1..=20 distinct run ids, in the order given.
fn run_ids(request: &Value) -> Result<Vec<String>, String> {
    let list = match request.get("runs") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err("runs must be a list of run IDs".into()),
    };
    if list.len() > MAX_RUNS {
        return Err(format!("A report covers at most {MAX_RUNS} runs"));
    }
    let mut ids: Vec<String> = Vec::with_capacity(list.len());
    for value in list {
        match value.as_str() {
            Some(id) if valid_id(id) => {
                if !ids.iter().any(|seen| seen == id) {
                    ids.push(id.to_owned());
                }
            }
            _ => return Err("Each run must be a Glitch run ID".into()),
        }
    }
    Ok(ids)
}

impl Harness for Report {
    fn id(&self) -> &'static str {
        "report"
    }

    fn label(&self) -> &'static str {
        "Report"
    }

    fn launch(&self, request: &Value) -> Result<Launch, String> {
        let runs = run_ids(request)?;
        let title = text_field(request, "title", MAX_TITLE)
            .map_err(|_| format!("Title must be text (maximum {MAX_TITLE} characters)"))?;
        if title.chars().any(char::is_control) {
            return Err("Title must be one line of plain text".into());
        }
        let title = title.trim().to_owned();
        let mut argv = vec![LAUNCHER.to_owned()];
        if !runs.is_empty() {
            // The `=` form keeps a value from becoming a flag.
            argv.push(format!("--runs={}", runs.join(",")));
        }
        if !title.is_empty() {
            argv.push(format!("--title={title}"));
        }
        let mode = match runs.len() {
            0 => "all findings".to_owned(),
            1 => "1 run".to_owned(),
            n => format!("{n} runs"),
        };
        Ok(Launch {
            argv,
            target: if title.is_empty() {
                "Engagement report".to_owned()
            } else {
                title.clone()
            },
            mode,
            instruction: String::new(),
            params: json!({"runs": runs, "title": title}),
        })
    }

    /// The launcher exits 0 when the report is written: a report is not
    /// itself a finding, so it is never listed as one.
    fn outcome(&self, code: i32) -> RunStatus {
        match code {
            0 => RunStatus::Completed,
            _ => RunStatus::Failed,
        }
    }

    fn agent_tool(&self) -> Option<AgentTool> {
        Some(AgentTool {
            name: "write_report",
            description: "Write the engagement report: how you finish an engagement once your scans are done. Merges the findings of finished runs into one report, deduplicated across tools (the same issue found by several tools is one entry citing every run), ordered by severity, with findings a later Strix retest did not reproduce marked (still listed), and a coverage section naming failed runs and what was not tested. Leave runs empty for every finished run with findings (newest 20), or list the run ids of this engagement. Sends nothing to any target and takes a minute or two. Returns the run status and the start of report.md; give the operator its run id so they can open it.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "runs": {"type": "array", "items": {"type": "string", "description": "A finished run's id (32 hex characters)"},
                             "maxItems": MAX_RUNS, "description": "Runs to report on; empty for every finished run with findings"},
                    "title": {"type": "string", "description": "Report title, one line; default \"Security assessment report\""}
                },
                "additionalProperties": false
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn the_launcher_is_fixed_and_runs_are_one_validated_flag() {
        let launch = Report
            .launch(&json!({"runs": [A, B, A], "title": "  Acme Q4: --runs=x $(id)  "}))
            .unwrap();
        assert_eq!(
            launch.argv,
            [
                "/usr/local/bin/glitch-report".to_owned(),
                format!("--runs={A},{B}"),
                "--title=Acme Q4: --runs=x $(id)".to_owned(),
            ]
        );
        assert_eq!(launch.target, "Acme Q4: --runs=x $(id)");
        assert_eq!(launch.mode, "2 runs");
        assert_eq!(
            launch.params,
            json!({"runs": [A, B], "title": "Acme Q4: --runs=x $(id)"})
        );
    }

    #[test]
    fn no_runs_means_every_finished_run_with_findings() {
        for request in [json!({}), json!({"runs": null}), json!({"runs": []})] {
            let launch = Report.launch(&request).unwrap();
            assert_eq!(launch.argv, ["/usr/local/bin/glitch-report"]);
            assert_eq!(launch.target, "Engagement report");
            assert_eq!(launch.mode, "all findings");
        }
    }

    #[test]
    fn bad_requests_are_refused() {
        let many: Vec<String> = (0..21).map(|i| format!("{i:032x}")).collect();
        for request in [
            json!({"runs": A}),
            json!({"runs": [A, 7]}),
            json!({"runs": ["../../etc/passwd"]}),
            json!({"runs": [format!("-{}", &A[1..])]}),
            json!({"runs": [A.to_uppercase()]}),
            json!({"runs": [format!("{A},{B}")]}),
            json!({"runs": [&A[..31]]}),
            json!({"runs": [format!("{A}0")]}),
            json!({"runs": many}),
            json!({"title": "x".repeat(201)}),
            json!({"title": "line\nbreak"}),
            json!({"title": "bell\u{7}"}),
            json!({"title": 5}),
        ] {
            assert!(Report.launch(&request).is_err(), "{request}");
        }
        let twenty: Vec<String> = (0..20).map(|i| format!("{i:032x}")).collect();
        assert_eq!(
            Report.launch(&json!({"runs": twenty})).unwrap().mode,
            "20 runs"
        );
    }

    #[test]
    fn a_written_report_is_completed_not_findings() {
        assert_eq!(Report.outcome(0), RunStatus::Completed);
        assert_eq!(Report.outcome(2), RunStatus::Failed);
        assert_eq!(Report.outcome(1), RunStatus::Failed);
        assert_eq!(Report.max_concurrent(), 1);
    }

    #[test]
    fn the_agent_tool_offers_only_runs_and_title() {
        let tool = Report.agent_tool().unwrap();
        assert_eq!(tool.name, "write_report");
        let properties: Vec<&String> = tool.parameters["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(properties, ["runs", "title"]);
    }
}
