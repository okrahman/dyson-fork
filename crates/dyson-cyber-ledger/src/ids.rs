//! Identifiers, hashes and time, mirroring Glitch's own conventions
//! (`crates/glitch/src/runs.rs` `valid_id` and `now`) without depending on
//! the Glitch binary crate.

use std::fmt;
use std::str::FromStr;

use sha2::{Digest, Sha256};

/// 32 lowercase hex: investigation, run and session IDs, like Glitch's.
pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A fresh 32-hex ID.
pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The path component for a user: the first 32 hex characters of the
/// SHA-256 of the user ID, so any user ID is a safe path component and Swarm
/// can match a path to a caller without reading the file.
pub fn user_key(user_id: &str) -> String {
    let mut key = sha256_hex(user_id.as_bytes());
    key.truncate(32);
    key
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Now, as the RFC 3339 UTC timestamp with milliseconds events carry.
pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Printable text without control characters, at most `max` bytes.
pub(crate) fn plain(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

/// A user ID as Swarm stamps it: any printable text up to 256 bytes.
pub(crate) fn valid_user_id(user_id: &str) -> bool {
    plain(user_id, 256)
}

/// Instance IDs appear inside event IDs, so they may not contain `:`.
pub(crate) fn valid_instance_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// `<instance-id>:<investigation-id>:<epoch>:<seq>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EventId {
    pub instance: String,
    pub investigation: String,
    pub epoch: u64,
    pub seq: u64,
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}:{}",
            self.instance, self.investigation, self.epoch, self.seq
        )
    }
}

impl FromStr for EventId {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.split(':');
        let (Some(instance), Some(investigation), Some(epoch), Some(seq), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(());
        };
        let number = |part: &str| {
            if part.is_empty() || part.len() > 19 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(());
            }
            part.parse::<u64>().map_err(|_| ())
        };
        if !valid_instance_id(instance) || !valid_id(investigation) {
            return Err(());
        }
        Ok(Self {
            instance: instance.to_owned(),
            investigation: investigation.to_owned(),
            epoch: number(epoch)?,
            seq: number(seq)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_keys_are_32_hex_and_stable() {
        let key = user_key("auth0|someone");
        assert!(valid_id(&key));
        assert_eq!(key, user_key("auth0|someone"));
        assert_ne!(key, user_key("auth0|someone-else"));
    }

    #[test]
    fn event_ids_round_trip_and_reject_junk() {
        let id: EventId = "vm-1:0123456789abcdef0123456789abcdef:2:42"
            .parse()
            .unwrap();
        assert_eq!((id.epoch, id.seq), (2, 42));
        assert_eq!(id.to_string(), "vm-1:0123456789abcdef0123456789abcdef:2:42");
        for bad in [
            "",
            "vm:abc:1:1",
            "vm-1:0123456789abcdef0123456789abcdef:1",
            "vm-1:0123456789abcdef0123456789abcdef:1:x",
            "vm-1:0123456789abcdef0123456789abcdef:1:1:1",
            "v m:0123456789abcdef0123456789abcdef:1:1",
        ] {
            assert!(bad.parse::<EventId>().is_err(), "{bad}");
        }
    }
}
