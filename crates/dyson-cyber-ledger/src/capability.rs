//! Run and session capabilities: random 256-bit tokens of which only the
//! SHA-256 is kept, in memory. A Glitch restart forgets them, which is
//! safe because a restart also interrupts every run.
//!
//! A run's token is delivered as a file `<dir>/<run-id>` (mode 0600,
//! written atomically) that the launcher names in its MCP entry, never in
//! an environment, prompt or a file under `kb/`. Revoking removes the file.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::RngExt;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{LedgerError, Result};
use crate::ids::valid_id;
use crate::toolset::Principal;
use crate::viewer::WriteBudget;

/// A capability token. Its `Debug` and `Display` never show the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// The secret, for delivery only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// What a capability is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// A harness run (`harness` is its ID: `strix`, ...).
    Run { run_id: String, harness: String },
    /// A parent-agent session.
    Session { session_id: String },
}

/// What a capability grants. The read set always includes `home`.
#[derive(Debug, Clone)]
pub struct Grant {
    pub subject: Subject,
    /// The user of the home investigation.
    pub user_id: String,
    pub home: String,
    pub read_set: BTreeSet<String>,
    /// May follow report links.
    pub evidence: bool,
    /// Writes allowed with this capability.
    pub budget: u32,
    /// `None`: until revoked.
    pub ttl: Option<Duration>,
}

struct Entry {
    hash: [u8; 32],
    principal: Principal,
    expires: Option<Instant>,
    subject: Subject,
}

/// The in-memory registry.
#[derive(Default)]
pub struct Capabilities {
    entries: Mutex<HashMap<[u8; 32], Arc<Entry>>>,
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

impl Capabilities {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<[u8; 32], Arc<Entry>>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mint a token for `grant`. The token is returned once; only its
    /// hash is kept.
    pub fn mint(&self, grant: Grant) -> Result<Token> {
        let budget = WriteBudget::new(grant.budget);
        let mut read_set = grant.read_set.clone();
        read_set.insert(grant.home.clone());
        let principal = match &grant.subject {
            Subject::Run { run_id, harness } => Principal::run(
                &grant.user_id,
                harness,
                run_id,
                &grant.home,
                read_set,
                grant.evidence,
                budget,
            )?,
            Subject::Session { session_id } => Principal::session(
                &grant.user_id,
                session_id,
                &grant.home,
                read_set,
                grant.evidence,
                Some(budget),
            )?,
        };
        let mut bytes = [0u8; 32];
        rand::rng().fill(&mut bytes);
        let token = hex::encode(bytes);
        let digest = hash(&token);
        let entry = Arc::new(Entry {
            hash: digest,
            principal,
            expires: grant.ttl.map(|ttl| Instant::now() + ttl),
            subject: grant.subject,
        });
        self.lock().insert(digest, entry);
        Ok(Token(token))
    }

    /// The principal for a presented token, if it is known and not
    /// expired. The comparison of hashes is constant-time.
    pub fn lookup(&self, token: &str) -> Option<Principal> {
        if token.len() != 64 {
            return None;
        }
        let digest = hash(token);
        let entry = self.lock().get(&digest).cloned()?;
        if !bool::from(entry.hash.ct_eq(&digest)) {
            return None;
        }
        if entry
            .expires
            .is_some_and(|expires| Instant::now() >= expires)
        {
            self.lock().remove(&digest);
            return None;
        }
        Some(entry.principal.clone())
    }

    /// Revoke one token.
    pub fn revoke(&self, token: &str) -> bool {
        self.lock().remove(&hash(token)).is_some()
    }

    /// Revoke every capability of a run (at `Runs::finish`).
    pub fn revoke_run(&self, run_id: &str) -> usize {
        self.revoke_where(
            |subject| matches!(subject, Subject::Run { run_id: id, .. } if id == run_id),
        )
    }

    /// Revoke every capability of a session.
    pub fn revoke_session(&self, session_id: &str) -> usize {
        self.revoke_where(
            |subject| matches!(subject, Subject::Session { session_id: id } if id == session_id),
        )
    }

    fn revoke_where(&self, matches: impl Fn(&Subject) -> bool) -> usize {
        let mut entries = self.lock();
        let before = entries.len();
        entries.retain(|_, entry| !matches(&entry.subject));
        before - entries.len()
    }

    /// Mint a run capability and deliver it as `<dir>/<run-id>`.
    pub fn mint_run_file(&self, dir: &Path, grant: Grant) -> Result<PathBuf> {
        let Subject::Run { run_id, .. } = &grant.subject else {
            return Err(LedgerError::invalid("A token file is for a run"));
        };
        let run_id = run_id.clone();
        let token = self.mint(grant)?;
        match write_token_file(dir, &run_id, &token) {
            Ok(path) => Ok(path),
            Err(error) => {
                self.revoke(token.expose());
                Err(error.into())
            }
        }
    }

    /// Revoke a run's capabilities and remove its token file.
    pub fn revoke_run_file(&self, dir: &Path, run_id: &str) -> std::io::Result<()> {
        self.revoke_run(run_id);
        remove_token_file(dir, run_id)
    }
}

/// Write `token` to `<dir>/<run-id>` with mode 0600, atomically (a
/// dot-prefixed temporary file renamed into place). `dir` is created with
/// mode 0700 if missing.
pub fn write_token_file(dir: &Path, run_id: &str, token: &Token) -> std::io::Result<PathBuf> {
    if !valid_id(run_id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid run id",
        ));
    }
    if !dir.exists() {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let temporary = dir.join(format!(".{run_id}.tmp"));
    let _ = fs::remove_file(&temporary);
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(token.expose().as_bytes())?;
        file.sync_all()?;
    }
    let path = dir.join(run_id);
    fs::rename(&temporary, &path)?;
    Ok(path)
}

/// Remove `<dir>/<run-id>`; a missing file is fine.
pub fn remove_token_file(dir: &Path, run_id: &str) -> std::io::Result<()> {
    if !valid_id(run_id) {
        return Ok(());
    }
    match fs::remove_file(dir.join(run_id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(run: &str) -> Grant {
        Grant {
            subject: Subject::Run {
                run_id: run.into(),
                harness: "strix".into(),
            },
            user_id: "alice".into(),
            home: "0123456789abcdef0123456789abcdef".into(),
            read_set: BTreeSet::new(),
            evidence: false,
            budget: 200,
            ttl: None,
        }
    }

    #[test]
    fn tokens_are_random_hashed_and_revocable() {
        let caps = Capabilities::new();
        let run = "a".repeat(32);
        let first = caps.mint(grant(&run)).unwrap();
        let second = caps.mint(grant(&run)).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.expose().len(), 64);
        assert_eq!(format!("{first:?}"), "Token(..)");
        assert!(caps.lookup(first.expose()).is_some());
        assert!(caps.lookup(&"0".repeat(64)).is_none());
        assert!(caps.lookup("short").is_none());
        // Nothing but hashes is stored.
        assert!(
            caps.lock()
                .keys()
                .all(|key| hex::encode(key) != first.expose())
        );
        assert_eq!(caps.revoke_run(&run), 2);
        assert!(caps.lookup(first.expose()).is_none());
    }

    #[test]
    fn expired_tokens_are_refused() {
        let caps = Capabilities::new();
        let mut short = grant(&"b".repeat(32));
        short.ttl = Some(Duration::from_millis(0));
        let token = caps.mint(short).unwrap();
        assert!(caps.lookup(token.expose()).is_none());
    }

    #[test]
    fn token_files_are_private_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let caps = Capabilities::new();
        let run = "c".repeat(32);
        let cap_dir = dir.path().join("cap");
        let path = caps.mint_run_file(&cap_dir, grant(&run)).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&cap_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let token = fs::read_to_string(&path).unwrap();
        assert!(caps.lookup(&token).is_some());
        assert_eq!(
            fs::read_dir(&cap_dir).unwrap().count(),
            1,
            "no temporary left"
        );
        caps.revoke_run_file(&cap_dir, &run).unwrap();
        assert!(!path.exists());
        assert!(caps.lookup(&token).is_none());
    }
}
