//! Holding the investigation ledger still while Swarm replays `kb/ledger/`
//! files during state restore.
//!
//! The ledger appends to `kb/ledger/` segments through open file handles. A
//! replay that rewrote those files concurrently would leave later writes
//! landing in truncated or replaced files. Before writing the first replayed
//! file under `kb/ledger/`, state restore takes an exclusive `flock` on
//! `<workspace>/.glitch-ledger/replay.lock` (waiting for any write in flight,
//! which holds it shared) and atomically writes a new generation into
//! `replay.gen` beside it. It holds the lock until `/api/admin/configure`
//! reports the restore complete. The names match `dyson-cyber-ledger`'s
//! `replay` module.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// Hidden ledger state directory, relative to the workspace.
pub const STATE_DIR: &str = ".glitch-ledger";
pub const LOCK_FILE: &str = "replay.lock";
pub const GEN_FILE: &str = "replay.gen";
/// How long a replay waits for a ledger write in flight.
pub const WAIT: Duration = Duration::from_secs(30);

static GEN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Generate a fresh 32-hex restore/replay identifier guaranteed to differ
/// from `previous` (if any).
pub fn fresh_restore_id(previous: Option<&str>) -> String {
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = GEN_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut h = Sha256::new();
        h.update(nanos.to_le_bytes());
        h.update(seq.to_le_bytes());
        h.update(std::process::id().to_le_bytes());
        if let Some(prev) = previous {
            h.update(prev.as_bytes());
        }
        let hex_full = hex::encode(h.finalize());
        let id = hex_full[..32].to_owned();
        if previous != Some(id.as_str()) {
            return id;
        }
    }
}

#[derive(Default)]
pub struct LedgerHold {
    /// The locked file; dropping it releases the lock.
    file: Option<File>,
}

impl LedgerHold {
    pub fn held(&self) -> bool {
        self.file.is_some()
    }

    /// Take the lock (once per replay) and start a new generation.
    /// Blocking: call off the async workers.
    pub fn acquire(&mut self, workspace: &Path, wait: Duration) -> io::Result<()> {
        if self.file.is_some() {
            return Ok(());
        }
        let dir = workspace.join(STATE_DIR);
        std::fs::create_dir_all(&dir)?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(LOCK_FILE))?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "a ledger write held the replay lock too long",
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
        let previous = std::fs::read_to_string(dir.join(GEN_FILE)).ok();
        let generation = fresh_restore_id(previous.as_deref());
        let tmp = dir.join(format!(".{GEN_FILE}.tmp"));
        std::fs::write(&tmp, generation.as_bytes())?;
        File::open(&tmp)?.sync_all()?;
        std::fs::rename(&tmp, dir.join(GEN_FILE))?;
        File::open(&dir)?.sync_all()?;
        self.file = Some(file);
        tracing::info!("state restore: cyber ledger held for replay");
        Ok(())
    }

    /// The replay ended: release the exclusive lock so the ledger can reopen
    /// on the new restore status. Explicitly unlocks before dropping so any
    /// concurrent `fork()` pre-`exec` child fd cannot briefly retain the flock.
    pub fn release(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
            tracing::info!("state restore: cyber ledger released");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation(workspace: &Path) -> String {
        std::fs::read_to_string(workspace.join(STATE_DIR).join(GEN_FILE)).unwrap()
    }

    #[test]
    fn a_replay_holds_the_lock_and_starts_a_new_generation_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut hold = LedgerHold::default();
        hold.acquire(dir.path(), WAIT).unwrap();
        let first = generation(dir.path());
        // A second file of the same replay keeps the same generation.
        hold.acquire(dir.path(), WAIT).unwrap();
        assert_eq!(generation(dir.path()), first);
        let writer = File::open(dir.path().join(STATE_DIR).join(LOCK_FILE)).unwrap();
        assert!(matches!(
            writer.try_lock_shared(),
            Err(TryLockError::WouldBlock)
        ));
        hold.release();
        writer.try_lock_shared().unwrap();
        writer.unlock().unwrap();
        // The next replay is a new generation.
        hold.acquire(dir.path(), WAIT).unwrap();
        assert_ne!(generation(dir.path()), first);
    }

    #[test]
    fn a_replay_waits_for_a_write_in_flight_and_gives_up_after_its_wait() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(STATE_DIR)).unwrap();
        let writer = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.path().join(STATE_DIR).join(LOCK_FILE))
            .unwrap();
        writer.lock_shared().unwrap();
        let mut hold = LedgerHold::default();
        let error = hold
            .acquire(dir.path(), Duration::from_millis(200))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(!hold.held());
        assert!(!dir.path().join(STATE_DIR).join(GEN_FILE).exists());
        writer.unlock().unwrap();
        hold.acquire(dir.path(), Duration::from_millis(200))
            .unwrap();
        assert!(hold.held());
    }
}
