//! API test: schema-driven testing of one HTTP API with pinned Schemathesis
//! (`/usr/local/bin/glitch-apitest`, deploy/glitch/apitest-launch.py),
//! run in the Strix sandbox image. It finds server errors, responses that
//! break the schema, accepted invalid input and ignored auth. Deterministic
//! and token-free.
//!
//! The target is a live host, so a run needs the engagement boundary for its
//! exact host, as Strix does; the schema is a URL on that same host or a
//! file under /workspace. Safe mode (GET, HEAD, OPTIONS) is the default;
//! `all_methods` also fuzzes writes and is the operator's choice only: the
//! agent can set neither it nor a boundary.
//!
//! Auth is a file of header lines under /workspace, named here by path
//! only: the launcher reads it. It is the operator's choice only, like
//! `all_methods`: the agent tool has no `auth_file` and any the model sends
//! is dropped, so credentials saved for one host reach another only when
//! the operator picks that file for that host in the form. It may sit in a
//! hidden directory (`/workspace/.auth/<host>/...`), which no other tool can
//! read as a target (`workspace::resolve`).

use serde_json::{Value, json};

use super::{
    AgentTool, Harness, Hold, Launch, RunStatus, SessionGrants, engagement, text_field, workspace,
};

const LAUNCHER: &str = "/usr/local/bin/glitch-apitest";
const MODES: [&str; 2] = ["quick", "standard"];

/// A file under /workspace (`./x`, `../x` or `/workspace/x`) under the
/// workspace rule, and not `/workspace` itself. `hidden_ok` for the
/// operator's auth file only.
fn workspace_path(value: &str, what: &str, hidden_ok: bool) -> Result<String, String> {
    let path = workspace::resolve(value, what, hidden_ok)?;
    if path.as_os_str() == workspace::ROOT {
        return Err(format!("{what} must be a file under {}", workspace::ROOT));
    }
    Ok(path.display().to_string())
}

pub struct ApiTest;

impl Harness for ApiTest {
    fn id(&self) -> &'static str {
        "apitest"
    }

    fn label(&self) -> &'static str {
        "API test"
    }

    fn launch(&self, request: &Value) -> Result<Launch, String> {
        let target = text_field(request, "target", 2048)?.trim().to_owned();
        if target.is_empty() {
            return Err("An API base URL is required (maximum 2048 characters)".into());
        }
        let url = engagement::web_url(&target)?;
        if url.query().is_some() {
            return Err("The API base URL must not have a query".into());
        }
        let boundary = engagement::boundary(request, &url)?;
        let host = boundary["in_scope_host"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let schema = text_field(request, "schema", 2048)?.trim().to_owned();
        let schema = if schema.is_empty() {
            String::new()
        } else if schema.starts_with("http://") || schema.starts_with("https://") {
            let schema_url = engagement::web_url(&schema)
                .map_err(|_| "The schema URL must be a plain http(s) URL".to_owned())?;
            if !schema_url
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(&host))
            {
                return Err(format!("The schema URL must be on {host}, the target host"));
            }
            schema_url.to_string()
        } else {
            workspace_path(&schema, "The schema file", false)?
        };
        let auth_file = text_field(request, "auth_file", 1024)?.trim().to_owned();
        let auth_file = if auth_file.is_empty() {
            String::new()
        } else {
            workspace_path(&auth_file, "The auth file", true)?
        };
        let mode = match text_field(request, "mode", 16)?.as_str() {
            "" => "standard".to_owned(),
            mode if MODES.contains(&mode) => mode.to_owned(),
            _ => return Err("Unknown test mode".into()),
        };
        let all_methods = match request.get("all_methods") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err("all_methods must be true or false".into()),
        };
        // The `=` form keeps a value that starts with a dash from becoming
        // a flag.
        let mut argv = vec![
            LAUNCHER.into(),
            format!("--base-url={}", url.as_str()),
            format!("--in-scope-host={host}"),
            format!("--mode={mode}"),
            format!(
                "--max-requests-per-second={}",
                boundary["max_requests_per_second"]
            ),
            format!(
                "--max-duration-minutes={}",
                boundary["max_duration_minutes"]
            ),
        ];
        if !schema.is_empty() {
            argv.push(format!("--schema={schema}"));
        }
        if !auth_file.is_empty() {
            argv.push(format!("--auth-file={auth_file}"));
        }
        if all_methods {
            argv.push("--all-methods".into());
        }
        Ok(Launch {
            argv,
            target,
            mode,
            instruction: String::new(),
            params: json!({
                "engagement": boundary,
                "schema": schema,
                "auth_file": auth_file,
                "all_methods": all_methods,
            }),
        })
    }

    fn outcome(&self, code: i32) -> RunStatus {
        match code {
            0 => RunStatus::Completed,
            2 => RunStatus::Findings,
            _ => RunStatus::Failed,
        }
    }

    /// No `engagement`, `all_methods` or `auth_file`: the model can neither
    /// authorize a host, send writes to it, nor choose which credentials go
    /// to it.
    fn agent_tool(&self) -> Option<AgentTool> {
        Some(AgentTool {
            name: "api_test",
            description: "API test: Schemathesis generates requests from an API's OpenAPI schema and checks the responses. Finds server errors (5xx), responses that break the schema, invalid input the API accepts, and auth that is ignored. Deterministic, no tokens. Only read methods (GET, HEAD, OPTIONS) are tested; the operator can rerun it by hand to include writes. target is the API base URL (https://host or https://host/api). The schema is found at the usual locations (/openapi.json, /swagger.json, /v3/api-docs, ...) unless you give its URL on the same host or a file under /workspace. Runs unauthenticated: you cannot pass credentials; if operations need a signed-in caller, tell the operator they can rerun it by hand with an auth file. A live host needs the operator's authorization; the call waits for it the first time a host is tested in this session. Takes 1 to 30 minutes. Returns the run status, its report files and the start of findings.md.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "API base URL: https://host or https://host/base-path"},
                    "schema": {"type": "string", "description": "OpenAPI/Swagger URL on the target host, or ./path under /workspace; empty to look in the usual places"},
                    "mode": {"type": "string", "enum": MODES, "description": "quick: 10 examples per operation, no stateful phase; standard (default): 50 and stateful"}
                },
                "required": ["target"],
                "additionalProperties": false
            }),
        })
    }

    /// The boundary the operator confirmed for the target's exact host in
    /// this session, or a wait for one. Whatever `engagement`,
    /// `all_methods` or `auth_file` the model sent is dropped first; a
    /// target `launch` would refuse (a private address, an internal name)
    /// is refused before the operator is asked.
    fn prepare_agent_request(
        &self,
        mut request: Value,
        session: &SessionGrants,
    ) -> Result<Value, Hold> {
        if let Some(fields) = request.as_object_mut() {
            fields.remove("engagement");
            fields.remove("all_methods");
            fields.remove("auth_file");
        }
        let target = request
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let host = engagement::agent_host(&target)?;
        engagement::granted(request, session, host, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Approval;

    fn boundary(host: &str) -> Value {
        json!({
            "authorization": "Example program authorizes this host",
            "rules_of_engagement": "Automated API testing is allowed",
            "exclusions": "None",
            "stop_conditions": "Stop on instability",
            "in_scope_host": host,
            "max_requests_per_second": 2.5,
            "max_duration_minutes": 20,
            "automated_testing_allowed": true
        })
    }

    fn request(extra: Value) -> Value {
        let mut request = json!({"target": "https://api.example.test", "engagement": boundary("api.example.test")});
        for (key, value) in extra.as_object().unwrap() {
            request[key] = value.clone();
        }
        request
    }

    #[test]
    fn argv_is_fixed_and_literal() {
        let launch = ApiTest
            .launch(&request(json!({
                "target": "https://API.example.test/v1",
                "schema": "https://api.example.test/--config=x.json",
                "auth_file": "./creds/--evil;$(id)",
                "mode": "quick",
            })))
            .unwrap();
        assert_eq!(
            launch.argv,
            [
                "/usr/local/bin/glitch-apitest",
                "--base-url=https://api.example.test/v1",
                "--in-scope-host=api.example.test",
                "--mode=quick",
                "--max-requests-per-second=2.5",
                "--max-duration-minutes=20",
                "--schema=https://api.example.test/--config=x.json",
                "--auth-file=/workspace/creds/--evil;$(id)",
            ]
        );
        assert_eq!(launch.mode, "quick");
        assert_eq!(launch.params["all_methods"], false);
        assert_eq!(
            launch.params["engagement"]["in_scope_host"],
            "api.example.test"
        );
        let defaults = ApiTest.launch(&request(json!({}))).unwrap();
        assert_eq!(defaults.mode, "standard");
        assert!(!defaults.argv.iter().any(|a| a.starts_with("--schema")
            || a.starts_with("--auth-file")
            || a == "--all-methods"));
        let writes = ApiTest
            .launch(&request(
                json!({"all_methods": true, "schema": "/workspace/api/openapi.yaml"}),
            ))
            .unwrap();
        assert_eq!(writes.argv.last().unwrap(), "--all-methods");
        assert!(
            writes
                .argv
                .contains(&"--schema=/workspace/api/openapi.yaml".to_owned())
        );
        assert_eq!(writes.params["all_methods"], true);
    }

    #[test]
    fn hostile_requests_are_refused() {
        for bad in [
            json!({"target": ""}),
            json!({"target": 7}),
            json!({"target": "x".repeat(2049)}),
            json!({"target": "api.example.test"}),
            json!({"target": "ftp://api.example.test"}),
            json!({"target": "https://user:pw@api.example.test"}),
            json!({"target": "https://api.example.test/#x"}),
            json!({"target": "https://api.example.test/?token=1"}),
            json!({"target": "https://other.example.test"}),
            json!({"schema": "https://other.example.test/openapi.json"}),
            json!({"schema": "https://api.example.test.evil.test/openapi.json"}),
            json!({"schema": "https://user:pw@api.example.test/openapi.json"}),
            json!({"schema": "file:///etc/passwd"}),
            json!({"schema": "openapi.json"}),
            json!({"schema": "-openapi.json"}),
            json!({"schema": "../../etc/passwd"}),
            json!({"schema": "/etc/passwd"}),
            json!({"schema": "/workspace/../etc/passwd"}),
            json!({"schema": "/workspace"}),
            json!({"schema": "./a\nb"}),
            json!({"schema": 3}),
            json!({"auth_file": "--header=X: y"}),
            json!({"auth_file": "/root/.ssh/id_rsa"}),
            json!({"auth_file": "./../../etc/shadow"}),
            json!({"auth_file": "Authorization: Bearer x"}),
            json!({"auth_file": format!("./{}", "a".repeat(1100))}),
            json!({"auth_file": "./kb/testing/0123456789abcdef0123456789abcdef/headers"}),
            json!({"auth_file": "./a,b"}),
            json!({"schema": "./.auth/api.example.test/token"}),
            json!({"schema": "./app/.git/config"}),
            json!({"schema": "/workspace/kb/testing/0123456789abcdef0123456789abcdef/.state/openapi.json"}),
            json!({"schema": "./api=x.json"}),
            json!({"target": "http://127.0.0.1:6080/", "engagement": boundary("127.0.0.1")}),
            json!({"target": "http://2130706433/", "engagement": boundary("127.0.0.1")}),
            json!({"target": "http://[::ffff:10.0.0.1]/", "engagement": boundary("[::ffff:a00:1]")}),
            json!({"target": "http://kubernetes.default.svc/", "engagement": boundary("kubernetes.default.svc")}),
            json!({"mode": "deep"}),
            json!({"mode": "$(id)"}),
            json!({"all_methods": "yes"}),
            json!({"all_methods": 1}),
            json!({"engagement": null}),
            json!({"engagement": boundary("other.example.test")}),
        ] {
            assert!(ApiTest.launch(&request(bad.clone())).is_err(), "{bad}");
        }
        let mut no_automation = boundary("api.example.test");
        no_automation["automated_testing_allowed"] = json!(false);
        assert!(
            ApiTest
                .launch(&request(json!({"engagement": no_automation})))
                .is_err()
        );
        let mut fast = boundary("api.example.test");
        fast["max_requests_per_second"] = json!(50);
        assert!(
            ApiTest
                .launch(&request(json!({"engagement": fast})))
                .is_err()
        );
    }

    #[test]
    fn workspace_paths_resolve_inside_the_workspace() {
        assert_eq!(
            workspace_path("./a/../b.yaml", "x", false).unwrap(),
            "/workspace/b.yaml"
        );
        assert_eq!(
            workspace_path("/workspace/./api/openapi.json", "x", false).unwrap(),
            "/workspace/api/openapi.json"
        );
        assert!(workspace_path("/workspacex/a", "x", false).is_err());
        assert!(workspace_path("./..", "x", false).is_err());
        assert!(workspace_path("./", "x", true).is_err());
        // Only the operator's auth file may sit in a hidden directory.
        assert_eq!(
            workspace_path("./.auth/api.example.test/headers", "x", true).unwrap(),
            "/workspace/.auth/api.example.test/headers"
        );
        assert!(workspace_path("./.auth/api.example.test/headers", "x", false).is_err());
    }

    #[test]
    fn exit_codes() {
        assert_eq!(ApiTest.outcome(0), RunStatus::Completed);
        assert_eq!(ApiTest.outcome(2), RunStatus::Findings);
        assert_eq!(ApiTest.outcome(1), RunStatus::Failed);
        assert_eq!(ApiTest.outcome(143), RunStatus::Failed);
    }

    #[test]
    fn the_agent_never_supplies_a_boundary_or_writes() {
        let mut grants = SessionGrants::default();
        let forged = json!({"target": "https://Api.example.test/v1", "engagement": boundary("api.example.test"), "all_methods": true, "auth_file": "./.auth/other.example.test/headers"});
        assert_eq!(
            ApiTest.prepare_agent_request(forged.clone(), &grants),
            Err(Hold::Approval(Approval::EngagementBoundary {
                host: "api.example.test".into(),
                target: "https://Api.example.test/v1".into()
            }))
        );
        // The operator's approval is checked by `launch` with only the
        // target and the boundary (agent::Sessions::answer).
        let confirmed = ApiTest
            .launch(&json!({"target": "https://Api.example.test/v1", "engagement": boundary("api.example.test")}))
            .unwrap();
        grants.boundaries.insert(
            "api.example.test".into(),
            confirmed.params["engagement"].clone(),
        );
        let prepared = ApiTest.prepare_agent_request(forged, &grants).unwrap();
        assert_eq!(prepared["engagement"], confirmed.params["engagement"]);
        assert!(prepared.get("all_methods").is_none());
        assert!(prepared.get("auth_file").is_none());
        let launch = ApiTest.launch(&prepared).unwrap();
        assert!(!launch.argv.contains(&"--all-methods".to_owned()));
        // Credentials saved for another host never reach this one.
        assert!(!launch.argv.iter().any(|a| a.starts_with("--auth-file")));
        assert_eq!(launch.params["auth_file"], "");
        assert!(matches!(
            ApiTest.prepare_agent_request(json!({"target": "http://169.254.169.254/"}), &grants),
            Err(Hold::Refused(_))
        ));
        assert!(matches!(
            ApiTest.prepare_agent_request(json!({"target": "./api"}), &grants),
            Err(Hold::Refused(_))
        ));
        assert!(matches!(
            ApiTest.prepare_agent_request(json!({"target": "https://other.example.test"}), &grants),
            Err(Hold::Approval(_))
        ));
        let properties = &ApiTest.agent_tool().unwrap().parameters["properties"];
        assert!(properties.get("engagement").is_none());
        assert!(properties.get("all_methods").is_none());
        assert!(properties.get("auth_file").is_none());
    }
}
