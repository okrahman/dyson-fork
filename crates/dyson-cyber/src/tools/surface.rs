//! Surface map: what a domain or host exposes, so the operator (or the
//! parent agent) knows what to point Strix at. Deterministic and token
//! free. The pinned launcher (`/usr/local/bin/glitch-surface`,
//! deploy/glitch/surface-launch.py) runs ProjectDiscovery's
//! scanners from the Strix sandbox image; this module only validates the
//! request and builds its argv.
//!
//! Two modes, and the difference is the safety design:
//!
//! - `passive` (default): a domain name. Subdomains from third-party
//!   sources (certificate logs, passive DNS); no packet goes to the
//!   domain's hosts, so no engagement boundary.
//! - `probe`: one exact host, or an http(s) URL on it. Ports, web
//!   services and a crawl of that host only, so it requires the engagement
//!   boundary for exactly that host, as Strix does; its rate and time limit
//!   go to the launcher, and Glitch stops the run at the time limit.
//!
//! Both modes pass the address policy (`address`): a passive domain is not
//! an internal name; a probe host is a public name or a globally routable
//! IPv4 address.

use std::net::Ipv4Addr;

use serde_json::{Value, json};
use url::Host;

use super::{
    AgentTool, Harness, Hold, Launch, RunStatus, SessionGrants, address, engagement, text_field,
};

const LAUNCHER: &str = "/usr/local/bin/glitch-surface";
const MODES: [&str; 2] = ["passive", "probe"];
const MAX_TARGET: usize = 2048;
/// Glitch's backstop for a passive run; the launcher's own timeouts end it
/// well before.
const PASSIVE_MAX_MINUTES: u64 = 15;

/// A DNS host name as the launcher accepts it: lowercase LDH labels of 1 to
/// 63 characters, at least two of them, at most 253 characters, no trailing
/// dot, and a final label that is not all digits (so never an IP address),
/// and not an internal name ([`address::check_name`]). Upper case is
/// folded first; anything else is refused.
pub(crate) fn host_name(input: &str) -> Result<String, String> {
    const HINT: &str = "Enter a host name such as app.example.com (letters, digits, hyphens and dots; no scheme, port or path)";
    let host = input.trim().to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return Err(HINT.into());
    }
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |label: &&str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    if labels.len() < 2
        || !labels.iter().all(label_ok)
        || labels
            .last()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(HINT.into());
    }
    address::check_name(&host)?;
    Ok(host)
}

/// An IPv4 address a probe may target: globally routable unicast
/// ([`address::public_ipv4`]).
fn probe_ipv4(ip: Ipv4Addr) -> Result<String, String> {
    if !address::public_ipv4(ip) {
        return Err("That address cannot be probed: only public addresses can".into());
    }
    Ok(ip.to_string())
}

/// A probe target: `(exact lowercase host, target as the launcher gets it)`.
/// A bare host name or IPv4 address, or an http(s) URL on one (no
/// credentials, no fragment). IPv6 is refused: the VM has no IPv6 egress.
pub(crate) fn probe_target(input: &str) -> Result<(String, String), String> {
    let target = input.trim();
    if target.is_empty() || target.chars().count() > MAX_TARGET {
        return Err(format!(
            "A target is required (maximum {MAX_TARGET} characters)"
        ));
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let url = engagement::web_url(target)?;
        let host = match url.host() {
            Some(Host::Domain(name)) => host_name(name)?,
            Some(Host::Ipv4(ip)) => probe_ipv4(ip)?,
            Some(Host::Ipv6(_)) => return Err("IPv6 targets are not supported".into()),
            None => return Err("Target URL needs a host".into()),
        };
        return Ok((host, url.to_string()));
    }
    if target.contains(['/', ':', '@', '?', '#']) {
        return Err(
            "Enter one host (app.example.com) or an http(s) URL on it (https://app.example.com:8443/)"
                .into(),
        );
    }
    let host = match target.parse::<Ipv4Addr>() {
        Ok(ip) => probe_ipv4(ip)?,
        Err(_) => host_name(target)?,
    };
    Ok((host.clone(), host))
}

/// The run's mode: as given, else `probe` when the request carries an
/// engagement boundary (an operator's answer to the agent's probe), else
/// `passive`.
fn mode(request: &Value) -> Result<&'static str, String> {
    match text_field(request, "mode", 16)?.as_str() {
        "" if request.get("engagement").is_some_and(Value::is_object) => Ok("probe"),
        "" | "passive" => Ok("passive"),
        "probe" => Ok("probe"),
        _ => Err("Mode must be passive or probe".into()),
    }
}

pub struct Surface;

impl Harness for Surface {
    fn id(&self) -> &'static str {
        "surface"
    }

    fn label(&self) -> &'static str {
        "Surface map"
    }

    fn launch(&self, request: &Value) -> Result<Launch, String> {
        let raw = text_field(request, "target", MAX_TARGET)
            .map_err(|_| format!("A target is required (maximum {MAX_TARGET} characters)"))?;
        let mode = mode(request)?;
        // The `=` form keeps input that starts with a dash from becoming a
        // flag; validation already refuses one.
        if mode == "passive" {
            if raw.contains("://") {
                return Err(
                    "Passive mapping takes a domain name such as example.com, not a URL".into(),
                );
            }
            let domain = host_name(&raw)?;
            return Ok(Launch {
                argv: vec![
                    LAUNCHER.into(),
                    "--mode=passive".into(),
                    format!("--target={domain}"),
                ],
                target: domain,
                mode: mode.into(),
                instruction: String::new(),
                params: json!({"max_duration_minutes": PASSIVE_MAX_MINUTES}),
            });
        }
        let (host, target) = probe_target(&raw)?;
        let boundary = engagement::boundary_for_host(request, &host)?;
        let argv = vec![
            LAUNCHER.into(),
            "--mode=probe".into(),
            format!("--target={target}"),
            format!(
                "--max-requests-per-second={}",
                boundary["max_requests_per_second"]
            ),
            format!(
                "--max-duration-minutes={}",
                boundary["max_duration_minutes"]
            ),
        ];
        Ok(Launch {
            argv,
            target,
            mode: mode.into(),
            instruction: String::new(),
            params: json!({"engagement": boundary}),
        })
    }

    fn outcome(&self, code: i32) -> RunStatus {
        match code {
            0 => RunStatus::Completed,
            2 => RunStatus::Findings,
            _ => RunStatus::Failed,
        }
    }

    /// Light and token free: two runs side by side.
    fn max_concurrent(&self) -> usize {
        2
    }

    /// No `engagement` parameter: the model can never authorize a host.
    fn agent_tool(&self) -> Option<AgentTool> {
        Some(AgentTool {
            name: "surface_map",
            description: "Surface map: what a domain or host exposes, to decide what to test. Deterministic, uses no tokens. mode passive (default): target is a domain name (example.com); lists its subdomains from public sources such as certificate logs, without sending anything to its hosts, so it needs no authorization; takes 1 to 6 minutes. mode probe: target is one exact host or an http(s) URL on it; checks about 50 common TCP ports, fingerprints its web services (status, title, technologies, TLS) and crawls that host only, never following links to other hosts. A probe needs the operator's authorization for that host (the call waits for it the first time a host is touched in this session) and stays within its rate and time limit. Returns the run status, its report files and the start of findings.md; read surface.json for the full host, port and endpoint lists. Then give strix_scan the URLs worth testing.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "passive: a domain name such as example.com; probe: one host or https://host[:port]/path"},
                    "mode": {"type": "string", "enum": MODES, "description": "Default passive"}
                },
                "required": ["target"],
                "additionalProperties": false
            }),
        })
    }

    /// The mode is made explicit (default passive) so a boundary inserted
    /// here never turns a passive request into a probe. A probe gets the
    /// boundary the operator confirmed for its exact host in this session,
    /// or waits for one. Whatever `engagement` the model sent is dropped
    /// first.
    fn prepare_agent_request(
        &self,
        mut request: Value,
        session: &SessionGrants,
    ) -> Result<Value, Hold> {
        if let Some(fields) = request.as_object_mut() {
            fields.remove("engagement");
        }
        let mode = mode(&request).map_err(Hold::Refused)?;
        request["mode"] = json!(mode);
        if mode == "passive" {
            return Ok(request);
        }
        let target = request
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let (host, _) = probe_target(&target).map_err(Hold::Refused)?;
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
            "rules_of_engagement": "Automated testing allowed",
            "exclusions": "None",
            "stop_conditions": "Stop on instability",
            "in_scope_host": host,
            "max_requests_per_second": 0.5,
            "max_duration_minutes": 20,
            "automated_testing_allowed": true
        })
    }

    #[test]
    fn passive_needs_only_a_domain_and_no_boundary() {
        let launch = Surface.launch(&json!({"target": " Example.COM "})).unwrap();
        assert_eq!(
            launch.argv,
            [LAUNCHER, "--mode=passive", "--target=example.com"]
        );
        assert_eq!(
            (launch.target.as_str(), launch.mode.as_str()),
            ("example.com", "passive")
        );
        assert_eq!(launch.params, json!({"max_duration_minutes": 15}));
        let explicit = Surface
            .launch(&json!({"target": "xn--bcher-kva.example", "mode": "passive"}))
            .unwrap();
        assert_eq!(explicit.target, "xn--bcher-kva.example");
    }

    #[test]
    fn hostile_host_names_are_refused() {
        let long_label = format!("{}.com", "a".repeat(64));
        let long_name = format!("{}.com", ["abcdefghij"; 25].join("."));
        for target in [
            "",
            "   ",
            "-rf.example.com",
            "--config=x.example.com",
            "example.com.",
            "localhost",
            "com",
            "a..b.com",
            "-a.com",
            "a-.com",
            "a_b.example.com",
            "example.com;id",
            "$(touch /tmp/x).com",
            "`id`.com",
            "example.com/../etc",
            "../../etc/passwd",
            "/etc/passwd",
            "example.com:443",
            "user@example.com",
            "https://example.com",
            "1.2.3.4",
            "exa mple.com",
            "example.com\nevil.com",
            "例え.jp",
            long_label.as_str(),
            long_name.as_str(),
        ] {
            assert!(
                Surface.launch(&json!({"target": target})).is_err(),
                "{target:?}"
            );
        }
        assert!(Surface.launch(&json!({"target": 7})).is_err());
        assert!(
            Surface
                .launch(&json!({"target": "x".repeat(3000)}))
                .is_err()
        );
        assert!(
            Surface
                .launch(&json!({"target": "example.com", "mode": "active"}))
                .is_err()
        );
        assert!(
            Surface
                .launch(&json!({"target": "example.com", "mode": ["probe"]}))
                .is_err()
        );
    }

    #[test]
    fn a_probe_requires_the_boundary_for_its_exact_host() {
        for request in [
            json!({"target": "app.example.test", "mode": "probe"}),
            json!({"target": "app.example.test", "mode": "probe", "engagement": boundary("other.example.test")}),
            json!({"target": "app.example.test", "mode": "probe", "engagement": boundary("example.test")}),
            json!({"target": "https://app.example.test/", "mode": "probe", "engagement": boundary("www.app.example.test")}),
            json!({"target": "https://user:pw@app.example.test/", "mode": "probe", "engagement": boundary("app.example.test")}),
            json!({"target": "https://app.example.test/#x", "mode": "probe", "engagement": boundary("app.example.test")}),
            json!({"target": "ftp://app.example.test/", "mode": "probe", "engagement": boundary("app.example.test")}),
            json!({"target": "app.example.test:8080", "mode": "probe", "engagement": boundary("app.example.test")}),
            json!({"target": "https://[::1]/", "mode": "probe", "engagement": boundary("[::1]")}),
            json!({"target": "127.0.0.1", "mode": "probe", "engagement": boundary("127.0.0.1")}),
            json!({"target": "http://169.254.169.254/", "mode": "probe", "engagement": boundary("169.254.169.254")}),
            json!({"target": "0.0.0.0", "mode": "probe", "engagement": boundary("0.0.0.0")}),
            json!({"target": "https://a_b.example.test/", "mode": "probe", "engagement": boundary("a_b.example.test")}),
            json!({"target": "-x.example.test", "mode": "probe", "engagement": boundary("-x.example.test")}),
        ] {
            assert!(Surface.launch(&request).is_err(), "{request}");
        }
        let mut automated = boundary("app.example.test");
        automated["automated_testing_allowed"] = json!(false);
        assert!(
            Surface
                .launch(
                    &json!({"target": "app.example.test", "mode": "probe", "engagement": automated})
                )
                .is_err()
        );
    }

    #[test]
    fn a_probe_passes_its_limits_to_the_launcher() {
        let launch = Surface
            .launch(&json!({"target": "HTTPS://App.Example.test:8443/login?next=$(id)", "mode": "probe", "engagement": boundary("app.example.test")}))
            .unwrap();
        assert_eq!(
            launch.argv,
            [
                LAUNCHER,
                "--mode=probe",
                "--target=https://app.example.test:8443/login?next=$(id)",
                "--max-requests-per-second=0.5",
                "--max-duration-minutes=20",
            ]
        );
        assert_eq!(launch.mode, "probe");
        assert_eq!(
            launch.params["engagement"]["in_scope_host"],
            "app.example.test"
        );
        assert_eq!(launch.params["engagement"]["max_duration_minutes"], 20);
        let bare = Surface
            .launch(
                &json!({"target": "93.184.216.34", "mode": "probe", "engagement": boundary("93.184.216.34")}),
            )
            .unwrap();
        assert_eq!(bare.argv[2], "--target=93.184.216.34");
    }

    #[test]
    fn private_addresses_and_internal_names_are_never_mapped() {
        for target in [
            "10.1.2.3",
            "172.17.0.1",
            "192.168.0.10",
            "100.64.0.1",
            "198.18.0.1",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://[::ffff:10.0.0.1]/",
            "http://10.0.0.1:6080/",
            "kubernetes.default.svc",
            "api.default.svc.cluster.local",
            "host.docker.internal",
            "printer.local",
            "app.localhost",
        ] {
            let host = target.trim_start_matches("http://").trim_end_matches('/');
            assert!(
                Surface
                    .launch(
                        &json!({"target": target, "mode": "probe", "engagement": boundary(host)})
                    )
                    .is_err(),
                "{target}"
            );
            assert!(
                matches!(
                    Surface.prepare_agent_request(
                        json!({"target": target, "mode": "probe"}),
                        &SessionGrants::default()
                    ),
                    Err(Hold::Refused(_))
                ),
                "{target}"
            );
        }
        for domain in ["corp.internal", "svc.cluster.local", "home.arpa", "x.lan"] {
            assert!(
                Surface.launch(&json!({"target": domain})).is_err(),
                "{domain}"
            );
        }
    }

    #[test]
    fn a_boundary_without_a_mode_means_a_probe() {
        // Sessions::answer validates an operator's boundary with
        // launch({target, engagement}) and no mode.
        let launch = Surface
            .launch(
                &json!({"target": "app.example.test", "engagement": boundary("app.example.test")}),
            )
            .unwrap();
        assert_eq!(launch.mode, "probe");
        assert_eq!(
            launch.params["engagement"]["in_scope_host"],
            "app.example.test"
        );
    }

    #[test]
    fn exit_codes() {
        assert_eq!(Surface.outcome(0), RunStatus::Completed);
        assert_eq!(Surface.outcome(2), RunStatus::Findings);
        assert_eq!(Surface.outcome(1), RunStatus::Failed);
        assert_eq!(Surface.outcome(-9), RunStatus::Failed);
        assert_eq!(Surface.max_concurrent(), 2);
    }

    #[test]
    fn the_agent_never_supplies_a_boundary() {
        let mut grants = SessionGrants::default();
        // A passive request stays passive even with a forged boundary.
        let passive = Surface
            .prepare_agent_request(
                json!({"target": "example.com", "engagement": boundary("example.com")}),
                &grants,
            )
            .unwrap();
        assert_eq!(passive, json!({"target": "example.com", "mode": "passive"}));
        assert_eq!(Surface.launch(&passive).unwrap().mode, "passive");

        let forged = json!({"target": "https://App.example.test/x", "mode": "probe", "engagement": boundary("app.example.test")});
        assert_eq!(
            Surface.prepare_agent_request(forged.clone(), &grants),
            Err(Hold::Approval(Approval::EngagementBoundary {
                host: "app.example.test".into(),
                target: "https://App.example.test/x".into()
            }))
        );
        // As Sessions::answer checks the operator's boundary.
        let confirmed = Surface
            .launch(&json!({"target": "https://App.example.test/x", "engagement": boundary("app.example.test")}))
            .unwrap();
        grants.boundaries.insert(
            "app.example.test".into(),
            confirmed.params["engagement"].clone(),
        );
        let mut other = forged.clone();
        other["engagement"]["max_requests_per_second"] = json!(10);
        let prepared = Surface.prepare_agent_request(other, &grants).unwrap();
        assert_eq!(prepared["engagement"], confirmed.params["engagement"]);
        assert_eq!(
            Surface.launch(&prepared).unwrap().argv[3],
            "--max-requests-per-second=0.5"
        );
        assert!(matches!(
            Surface.prepare_agent_request(
                json!({"target": "other.example.test", "mode": "probe"}),
                &grants
            ),
            Err(Hold::Approval(_))
        ));
        assert!(matches!(
            Surface.prepare_agent_request(json!({"target": "127.0.0.1", "mode": "probe"}), &grants),
            Err(Hold::Refused(_))
        ));
        assert!(matches!(
            Surface
                .prepare_agent_request(json!({"target": "example.com", "mode": "deep"}), &grants),
            Err(Hold::Refused(_))
        ));
        let tool = Surface.agent_tool().unwrap();
        assert_eq!(tool.name, "surface_map");
        assert!(tool.parameters["properties"].get("engagement").is_none());
    }
}
