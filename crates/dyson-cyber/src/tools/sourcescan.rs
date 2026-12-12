//! Source scan: a fast, deterministic scan of source code with no model in
//! the loop (Semgrep rules, Trivy for vulnerable dependencies and
//! infrastructure files, gitleaks for committed secrets). It complements
//! Mantis, the slow AI review, and hands its top findings to it. The pinned
//! launcher (`/usr/local/bin/glitch-sourcescan`,
//! deploy/glitch/sourcescan-launch.py) reads the source in the VM
//! and runs the scanners from the sandbox image with no network.
//!
//! The target is a GitHub repository and branch, read exactly as Mantis
//! reads them (its validators and its branch check), or a path under
//! `/workspace` under the workspace rule (`workspace::resolve`: no
//! hidden component, no mount-option characters, not another run's
//! directory). Reading source touches no live host, so no engagement
//! boundary is needed.

use serde_json::{Value, json};

use super::{
    AgentTool, Harness, Hold, Launch, RunStatus, SessionGrants, mantis, text_field, workspace,
};

const LAUNCHER: &str = "/usr/local/bin/glitch-sourcescan";
const MODES: [&str; 2] = ["quick", "standard"];

pub struct Sourcescan;

fn is_local(target: &str) -> bool {
    workspace::is_local(target)
}

impl Harness for Sourcescan {
    fn id(&self) -> &'static str {
        "sourcescan"
    }

    fn label(&self) -> &'static str {
        "Source scan"
    }

    fn launch(&self, request: &Value) -> Result<Launch, String> {
        let target = text_field(request, "target", 4096)?.trim().to_owned();
        if target.is_empty() {
            return Err("A repository or a ./path is required".into());
        }
        let branch = text_field(request, "branch", 255)?;
        let mode = match text_field(request, "mode", 16)?.as_str() {
            "" => "quick".to_owned(),
            mode if MODES.contains(&mode) => mode.to_owned(),
            _ => return Err("Unknown scan mode".into()),
        };
        // The `=` form keeps user input that starts with a dash from
        // becoming a flag.
        if is_local(&target) {
            if !branch.is_empty() {
                return Err("A local path takes no branch".into());
            }
            let path = workspace::resolve(&target, "A local target", false)?;
            return Ok(Launch {
                argv: vec![
                    LAUNCHER.into(),
                    format!("--path={}", path.display()),
                    format!("--mode={mode}"),
                ],
                params: json!({"target": target}),
                target,
                mode,
                instruction: String::new(),
            });
        }
        let (owner, name) = mantis::repository(&target)?;
        if !mantis::valid_branch(&branch) {
            return Err("Choose a branch".into());
        }
        let url = format!("https://github.com/{owner}/{name}");
        Ok(Launch {
            argv: vec![
                LAUNCHER.into(),
                format!("--repository={url}"),
                format!("--branch={branch}"),
                format!("--mode={mode}"),
            ],
            target: format!("{owner}/{name}@{branch}"),
            mode,
            instruction: String::new(),
            params: json!({"target": format!("{owner}/{name}"), "repository": url, "branch": branch}),
        })
    }

    /// A repository's branches, as Mantis's form checks them.
    fn check(&self, request: &Value) -> Result<Value, String> {
        let target = text_field(request, "target", 4096)?.trim().to_owned();
        if is_local(&target) {
            return Err("A local path needs no check".into());
        }
        mantis::Mantis.check(&json!({ "repository": target }))
    }

    fn outcome(&self, code: i32) -> RunStatus {
        match code {
            0 => RunStatus::Completed,
            2 => RunStatus::Findings,
            _ => RunStatus::Failed,
        }
    }

    /// Scanners are short and use no model or shared state.
    fn max_concurrent(&self) -> usize {
        2
    }

    fn agent_tool(&self) -> Option<AgentTool> {
        Some(AgentTool {
            name: "source_scan",
            description: "Source scan, a fast deterministic scan of source code with no model: Semgrep rules for code flaws, Trivy for dependencies with known vulnerabilities (and Dockerfile/Kubernetes/Terraform misconfigurations), gitleaks for committed secrets (values redacted). Takes a GitHub repository (OWNER/REPO or URL; empty branch = default branch) or a ./path under /workspace. Touches no live system, so it needs no authorization. Takes 1 to 10 minutes. quick (default) scans the latest commit; standard adds more Semgrep rules and the last 500 commits of history for secrets. Run it before mantis_review and pass its top findings as that review's focus. Returns the run status, its report files and the start of findings.md.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "OWNER/REPO, https://github.com/OWNER/REPO, or ./path under /workspace"},
                    "branch": {"type": "string", "description": "Branch of a repository; empty for its default branch. Not for a path"},
                    "mode": {"type": "string", "enum": MODES, "description": "Depth; default quick"}
                },
                "required": ["target"],
                "additionalProperties": false
            }),
        })
    }

    /// An empty branch of a repository is its default branch, asked of
    /// GitHub as the form's check does.
    fn prepare_agent_request(
        &self,
        mut request: Value,
        _session: &SessionGrants,
    ) -> Result<Value, Hold> {
        let target = request
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let branch = request
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if is_local(&target) || !branch.trim().is_empty() {
            return Ok(request);
        }
        mantis::repository(&target).map_err(Hold::Refused)?;
        let checked = self.check(&request).map_err(Hold::Refused)?;
        let default = checked
            .get("default_branch")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                Hold::Refused("The repository has no default branch; name one".into())
            })?;
        request["branch"] = json!(default);
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_read_as_mantis_reads_it_and_the_launcher_is_fixed() {
        for target in [
            "acme/api",
            "https://github.com/acme/api",
            "github.com/acme/api.git",
        ] {
            let launch = Sourcescan
                .launch(&json!({"target": target, "branch": "release/1.0"}))
                .unwrap();
            assert_eq!(
                launch.argv,
                [
                    "/usr/local/bin/glitch-sourcescan",
                    "--repository=https://github.com/acme/api",
                    "--branch=release/1.0",
                    "--mode=quick",
                ],
                "{target}"
            );
            assert_eq!(launch.target, "acme/api@release/1.0");
            assert_eq!(launch.mode, "quick");
            assert_eq!(
                launch.params,
                json!({"target": "acme/api", "repository": "https://github.com/acme/api", "branch": "release/1.0"})
            );
        }
        let standard = Sourcescan
            .launch(&json!({"target": "acme/api", "branch": "main", "mode": "standard"}))
            .unwrap();
        assert_eq!(standard.argv.last().unwrap(), "--mode=standard");
    }

    #[test]
    fn local_paths_resolve_inside_the_workspace() {
        let launch = Sourcescan
            .launch(&json!({"target": "./repo/../app"}))
            .unwrap();
        assert_eq!(
            launch.argv,
            [
                "/usr/local/bin/glitch-sourcescan",
                "--path=/workspace/app",
                "--mode=quick"
            ]
        );
        assert_eq!(launch.target, "./repo/../app");
        assert_eq!(launch.params, json!({"target": "./repo/../app"}));
        assert!(
            Sourcescan
                .launch(&json!({"target": "/workspace/app"}))
                .unwrap()
                .argv
                .contains(&"--path=/workspace/app".to_owned())
        );
        let dashed = Sourcescan.launch(&json!({"target": "./--config"})).unwrap();
        assert_eq!(dashed.argv[1], "--path=/workspace/--config");
    }

    #[test]
    fn mount_options_hidden_paths_and_other_runs_are_refused() {
        for target in [
            // A comma would add docker --mount options (`source=/root`).
            "./x,source=/root",
            "./a\"b",
            "./--config=evil",
            "./a\tb",
            "./.git",
            "./app/.state/src",
            "/workspace/kb/testing/0123456789abcdef0123456789abcdef/.state/src",
            "./kb/testing/0123456789abcdef0123456789abcdef",
            "./kb/glitch",
        ] {
            assert!(
                Sourcescan.launch(&json!({"target": target})).is_err(),
                "{target}"
            );
        }
    }

    #[test]
    fn hostile_requests_are_refused() {
        for request in [
            json!({}),
            json!({"target": "  "}),
            json!({"target": 7}),
            json!({"target": "x".repeat(4097)}),
            json!({"target": "acme/api"}),
            json!({"target": "acme/api", "branch": "--upload-pack=x"}),
            json!({"target": "acme/api", "branch": "../../etc"}),
            json!({"target": "acme/api", "branch": "main;rm -rf /"}),
            json!({"target": "acme/api", "branch": "$(touch /tmp/x)"}),
            json!({"target": "acme/api", "branch": "x".repeat(256)}),
            json!({"target": "acme/api", "branch": "main", "mode": "deep"}),
            json!({"target": "acme/api", "branch": "main", "mode": ["quick"]}),
            json!({"target": "-x/api", "branch": "main"}),
            json!({"target": "https://user:pass@github.com/acme/api", "branch": "main"}),
            json!({"target": "https://gitlab.com/acme/api", "branch": "main"}),
            json!({"target": "git@github.com:acme/api.git", "branch": "main"}),
            json!({"target": "file:///etc/passwd", "branch": "main"}),
            json!({"target": "acme/api;id", "branch": "main"}),
            json!({"target": "acme/..", "branch": "main"}),
            json!({"target": "/etc"}),
            json!({"target": "../../etc/passwd"}),
            json!({"target": "./../../etc"}),
            json!({"target": "./app", "branch": "main"}),
        ] {
            assert!(Sourcescan.launch(&request).is_err(), "{request}");
        }
    }

    #[test]
    fn the_agent_names_a_branch_or_gets_the_default() {
        let named = json!({"target": "acme/api", "branch": "dev"});
        assert_eq!(
            Sourcescan.prepare_agent_request(named.clone(), &SessionGrants::default()),
            Ok(named)
        );
        let local = json!({"target": "./app"});
        assert_eq!(
            Sourcescan.prepare_agent_request(local.clone(), &SessionGrants::default()),
            Ok(local)
        );
        assert!(matches!(
            Sourcescan
                .prepare_agent_request(json!({"target": "not a repo"}), &SessionGrants::default()),
            Err(Hold::Refused(_))
        ));
        let schema = Sourcescan.agent_tool().unwrap().parameters;
        assert!(schema["properties"].get("engagement").is_none());
        assert_eq!(Sourcescan.max_concurrent(), 2);
    }

    #[test]
    fn a_local_path_has_no_check() {
        assert!(Sourcescan.check(&json!({"target": "./app"})).is_err());
        assert!(Sourcescan.check(&json!({"target": "not a repo"})).is_err());
    }

    #[test]
    fn exit_codes() {
        assert_eq!(Sourcescan.outcome(0), RunStatus::Completed);
        assert_eq!(Sourcescan.outcome(2), RunStatus::Findings);
        assert_eq!(Sourcescan.outcome(1), RunStatus::Failed);
        assert_eq!(Sourcescan.outcome(3), RunStatus::Failed);
    }
}
