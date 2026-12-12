//! The one address policy for every host a tool sends traffic to or pulls
//! from (Strix, API test and Surface map targets, a passive map's domain,
//! an image's registry): a public host only. IP literals must be globally
//! routable unicast; names that only mean something inside a private
//! network (`localhost`, single labels, `.local`, `.internal`, `.svc`,
//! ...) are refused. Checked on the host as `url::Url` normalizes it, so
//! `http://2130706433/`, `http://0x7f.1/` and `http://[::ffff:10.0.0.1]/`
//! are the loopback and private addresses they are.
//!
//! Names that merely resolve to a private address are not caught here (no
//! DNS lookups in the harness): the VM's egress firewall refuses those.

use std::net::{Ipv4Addr, Ipv6Addr};

use url::Host;

const REFUSED: &str = "Only public hosts can be tested (no localhost, private, link-local or internal addresses or names)";

/// Suffixes of names that only resolve inside a private network (or never
/// on the internet). `.test`, `.example` and `.invalid` stay allowed: they
/// resolve nowhere and keep examples readable.
const INTERNAL_SUFFIXES: [&str; 14] = [
    ".localhost",
    ".local",
    ".localdomain",
    ".internal",
    ".svc",
    ".cluster.local",
    ".arpa",
    ".home.arpa",
    ".lan",
    ".intranet",
    ".corp",
    ".home",
    ".private",
    ".onion",
];

/// A host as `url` parses it: a domain name or an IP literal.
pub(crate) fn check(host: &Host<&str>) -> Result<(), String> {
    let public = match host {
        Host::Domain(name) => return check_name(name),
        Host::Ipv4(address) => public_ipv4(*address),
        Host::Ipv6(address) => public_ipv6(*address),
    };
    if public { Ok(()) } else { Err(REFUSED.into()) }
}

/// A host written as text (a boundary's host, a registry): parsed as a URL
/// host is (numeric IPv4 forms included), then [`check`]ed.
pub(crate) fn check_text(host: &str) -> Result<(), String> {
    let host = Host::parse(host.trim()).map_err(|_| REFUSED.to_owned())?;
    match &host {
        Host::Domain(name) => check(&Host::Domain(name.as_str())),
        Host::Ipv4(address) => check(&Host::Ipv4(*address)),
        Host::Ipv6(address) => check(&Host::Ipv6(*address)),
    }
}

/// A DNS name that is not internal by construction: at least two labels,
/// not `localhost`, not under one of [`INTERNAL_SUFFIXES`]. A trailing
/// dot is ignored for the check.
pub(crate) fn check_name(name: &str) -> Result<(), String> {
    let lower = name.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty()
        || !lower.contains('.')
        || lower == "localhost"
        || INTERNAL_SUFFIXES
            .iter()
            .any(|suffix| lower.ends_with(suffix) || lower == suffix[1..])
    {
        return Err(REFUSED.into());
    }
    Ok(())
}

/// Globally routable IPv4 unicast: not `0/8`, loopback, RFC 1918, CGNAT
/// `100.64/10`, link-local, the IETF `192.0.0/24`, documentation,
/// benchmarking `198.18/15`, the old 6to4 relay `192.88.99/24`,
/// multicast, `240/4` or broadcast.
pub(crate) fn public_ipv4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224)
}

/// Globally routable IPv6 unicast (`2000::/3`), minus documentation,
/// Teredo, ORCHID and benchmarking; an address that embeds IPv4
/// (IPv4-mapped, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`) is judged by its
/// IPv4 address. Loopback, unspecified, ULA, link-local, site-local and
/// multicast are outside `2000::/3`.
pub(crate) fn public_ipv6(address: Ipv6Addr) -> bool {
    if let Some(v4) = address.to_ipv4_mapped() {
        return public_ipv4(v4);
    }
    let s = address.segments();
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return public_ipv4(Ipv4Addr::new(
            (s[6] >> 8) as u8,
            s[6] as u8,
            (s[7] >> 8) as u8,
            s[7] as u8,
        ));
    }
    if s[0] == 0x2002 {
        return public_ipv4(Ipv4Addr::new(
            (s[1] >> 8) as u8,
            s[1] as u8,
            (s[2] >> 8) as u8,
            s[2] as u8,
        ));
    }
    s[0] & 0xe000 == 0x2000
        && !(s[0] == 0x2001 && s[1] == 0x0db8)
        && !(s[0] == 0x2001 && s[1] == 0)
        && !(s[0] == 0x2001 && s[1] == 0x0002 && s[2] == 0)
        && !(s[0] == 0x2001 && (0x0010..=0x002f).contains(&s[1]))
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn url_ok(target: &str) -> bool {
        let url = Url::parse(target).unwrap();
        check(&url.host().unwrap()).is_ok()
    }

    #[test]
    fn public_hosts_pass() {
        for target in [
            "https://app.example.test/",
            "https://staging.acme.test/",
            "https://github.com/google/mantis",
            "http://93.184.216.34/",
            "http://8.8.8.8:8080/",
            "http://[2606:4700:4700::1111]/",
            "http://[::ffff:93.184.216.34]/",
            "http://[2002:5db8:d822::1]/",
            "https://xn--bcher-kva.example/",
        ] {
            assert!(url_ok(target), "{target}");
        }
        assert!(check_text("registry.example.com").is_ok());
        assert!(check_text("1.1.1.1").is_ok());
    }

    #[test]
    fn private_and_internal_hosts_are_refused() {
        for target in [
            // Every spelling of loopback the URL parser normalizes.
            "http://127.0.0.1/",
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://0/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[::]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://[64:ff9b::a00:1]/",
            "http://[2002:a00:1::1]/",
            "http://[::127.0.0.1]/",
            // Private, shared, link-local and the rest.
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://172.31.255.255/",
            "http://192.168.1.1/",
            "http://100.64.0.1/",
            "http://100.127.255.254/",
            "http://169.254.169.254/",
            "http://192.0.0.1/",
            "http://192.0.2.1/",
            "http://198.18.0.1/",
            "http://198.51.100.1/",
            "http://203.0.113.1/",
            "http://224.0.0.1/",
            "http://240.0.0.1/",
            "http://255.255.255.255/",
            "http://[fc00::1]/",
            "http://[fd12:3456::1]/",
            "http://[fe80::1]/",
            "http://[fec0::1]/",
            "http://[ff02::1]/",
            "http://[2001:db8::1]/",
            "http://[2001::1]/",
            "http://[100::1]/",
            // Names internal by construction.
            "http://localhost/",
            "http://LOCALHOST./",
            "http://app.localhost/",
            "http://printer.local/",
            "http://metadata.google.internal/",
            "http://host.docker.internal/",
            "http://gateway.docker.internal/",
            "http://kubernetes.default.svc/",
            "http://api.default.svc.cluster.local/",
            "http://router.home.arpa/",
            "http://1.0.0.127.in-addr.arpa/",
            "http://nas.lan/",
            "http://wiki.intranet/",
            "http://kubernetes/",
            "http://glitch/",
            "http://abc.onion/",
        ] {
            assert!(!url_ok(target), "{target}");
        }
        for host in ["10.0.0.5", "2130706433", "[::1]", "localhost", "a_b", ""] {
            assert!(check_text(host).is_err(), "{host:?}");
        }
        assert!(check_name("kubernetes.default").is_ok()); // left to the firewall
        assert!(check_name("svc").is_err());
    }

    #[test]
    fn public_ranges_border_private_ones() {
        for (address, public) in [
            ("9.255.255.255", true),
            ("11.0.0.0", true),
            ("100.63.255.255", true),
            ("100.128.0.0", true),
            ("172.15.255.255", true),
            ("172.32.0.0", true),
            ("192.167.255.255", true),
            ("198.17.255.255", true),
            ("198.20.0.0", true),
            ("223.255.255.255", true),
            ("100.64.0.0", false),
            ("172.16.0.0", false),
        ] {
            assert_eq!(public_ipv4(address.parse().unwrap()), public, "{address}");
        }
    }
}
