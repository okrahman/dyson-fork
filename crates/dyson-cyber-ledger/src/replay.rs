//! Staying out of the way of a state replay.
//!
//! The sidecar holds `<state_dir>/replay.lock` exclusively from the first
//! replayed `kb/ledger/` file until the replay ends, and writes a new
//! generation into `replay.gen` when it takes it (the sidecar's
//! `ledger_hold` module; the names are shared). Every write here takes the
//! lock shared, so a replay waits for a write in flight, and no write
//! starts while one runs. A write that finds the lock held, or a
//! generation other than the one the gate opened with, is refused and
//! closes the gate: its open segment handles may point at files the
//! replay rewrote. Only a restore signal reopens it.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

pub(crate) const LOCK_FILE: &str = "replay.lock";
pub(crate) const GEN_FILE: &str = "replay.gen";
pub(crate) const REASON: &str = "a replay of this volume is in progress";

/// Held for the length of one write; dropping it releases the lock.
#[must_use]
pub(crate) struct ReplayGuard {
    _file: File,
}

pub(crate) enum Replay {
    /// No replay is running; `generation` is the last one's ("" if none).
    Clear {
        guard: ReplayGuard,
        generation: String,
    },
    Running,
}

/// Take the lock shared, without waiting, and read the generation.
pub(crate) fn check(state_dir: &Path) -> io::Result<Replay> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join(LOCK_FILE))?;
    match file.try_lock_shared() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(Replay::Running),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let generation = match std::fs::read_to_string(state_dir.join(GEN_FILE)) {
        Ok(text) => text.trim().to_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    Ok(Replay::Clear {
        guard: ReplayGuard { _file: file },
        generation,
    })
}
