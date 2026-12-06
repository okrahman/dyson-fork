//! Companion-safe Content-Security-Policy helpers ported from Glitch.
//!
//! When Swarm forwards a browser request for a Cyber Dyson instance, it stamps
//! `x-swarm-instance-host` with `<instance-id>.<apex>`. Validating that host
//! as a plain DNS name of at least three labels yields the sibling-frame
//! origin `https://*.<apex>` for the Companion tab's sandboxed iframe without
//! ever reflecting untrusted characters into the CSP header.

use http::{HeaderMap, header};

use crate::operator::INSTANCE_HOST_HEADER;

/// The apex of an `<instance>.<apex>` host (`a.b.c` -> `b.c`), only when the
/// header is a plain DNS name of at least three labels (with an optional
/// numeric port). Anything else returns `None` so untrusted text can never
/// reach a CSP directive.
pub fn apex(host: &str) -> Option<String> {
    let name = match host.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            name
        }
        Some(_) => return None,
        None => host,
    };
    if name.len() > 253 {
        return None;
    }
    let labels: Vec<&str> = name.split('.').collect();
    if labels.len() < 3 {
        return None;
    }
    let valid_label = |label: &&str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !labels.iter().all(valid_label) {
        return None;
    }
    // Reject bare IPv4 addresses (final label all digits).
    if labels.last()?.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(labels[1..].join(".").to_ascii_lowercase())
}

/// Extract the `frame-src` companion directive for `headers`, if a valid
/// `<instance>.<apex>` host is present in `x-swarm-instance-host` (falling
/// back to `Host`).
pub fn companion_frame_src(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get(INSTANCE_HOST_HEADER)
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())?;
    let apex = apex(host)?;
    Some(format!("frame-src 'self' https://*.{apex}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn apex_accepts_three_label_dns_names_and_rejects_injection() {
        assert_eq!(
            apex("abc123.dyson.myprivate.network").as_deref(),
            Some("dyson.myprivate.network")
        );
        assert_eq!(
            apex("Inst-1.Example.COM:443").as_deref(),
            Some("example.com")
        );
        for bad in [
            "localhost",
            "example.com",
            "127.0.0.1",
            "10.42.0.1:80",
            "a.b.c; script-src *",
            "-bad.example.com",
            "a..example.com",
            "a.b.123",
            "a.b.c:notaport",
        ] {
            assert_eq!(apex(bad), None, "{bad}");
        }
    }

    #[test]
    fn companion_frame_src_prefers_stamped_instance_host() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:80"));
        assert_eq!(companion_frame_src(&h), None);
        h.insert(
            INSTANCE_HOST_HEADER,
            HeaderValue::from_static("inst1.dyson.example.com"),
        );
        assert_eq!(
            companion_frame_src(&h).as_deref(),
            Some("frame-src 'self' https://*.dyson.example.com")
        );
    }
}
