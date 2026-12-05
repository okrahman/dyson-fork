//! Segment files and chain verification.
//!
//! A segment is `events-<epoch>-<nnnnnn>.jsonl`: created as a new file and
//! only ever appended to; never renamed, rewritten or truncated. Segments
//! are read in order of their number. The verified history is the longest
//! prefix whose hash chain holds; everything after the first break is
//! orphaned and left in place. A final line without its newline is torn:
//! readers ignore it and the writer never appends after it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ids::{EventId, sha256_hex};
use crate::model::{Event, SCHEMA};

/// `events-<epoch>-<number>.jsonl`, the number zero-padded to six digits.
pub(crate) fn segment_name(epoch: u64, number: u64) -> String {
    format!("events-{epoch}-{number:06}.jsonl")
}

pub(crate) fn parse_segment_name(name: &str) -> Option<(u64, u64)> {
    let rest = name.strip_prefix("events-")?.strip_suffix(".jsonl")?;
    let (epoch, number) = rest.split_once('-')?;
    let digits = |part: &str| {
        (!part.is_empty() && part.len() <= 19 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u64>().ok())
            .flatten()
    };
    if number.len() < 6 {
        return None;
    }
    let (epoch, number) = (digits(epoch)?, digits(number)?);
    (epoch >= 1 && number >= 1).then_some((epoch, number))
}

#[derive(Debug, Clone)]
pub(crate) struct SegmentFile {
    pub name: String,
    pub epoch: u64,
    pub number: u64,
    pub path: PathBuf,
}

/// The segments in a directory, by number (then epoch).
pub(crate) fn list_segments(dir: &Path) -> io::Result<Vec<SegmentFile>> {
    let mut segments = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some((epoch, number)) = parse_segment_name(name) else {
            continue;
        };
        if entry.file_type()?.is_file() {
            segments.push(SegmentFile {
                name: name.to_owned(),
                epoch,
                number,
                path: entry.path(),
            });
        }
    }
    segments.sort_by_key(|segment| (segment.number, segment.epoch));
    Ok(segments)
}

/// What a segment holds after verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentState {
    pub name: String,
    pub epoch: u64,
    pub number: u64,
    pub len: u64,
    pub sha256: String,
    /// Complete lines in the verified history.
    pub history_lines: u64,
    /// Complete lines after a break: outside the history.
    pub orphaned_lines: u64,
    /// Bytes after the last newline: a torn final line.
    pub torn_bytes: u64,
    /// The `seq` of the first history line, if the segment holds any.
    /// History lines are always the segment's first `history_lines` lines.
    #[serde(default)]
    pub first_seq: Option<u64>,
}

/// A run of orphaned lines: outside the history, left in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Orphan {
    pub segment: String,
    /// 0-based index of the first orphaned line in the segment.
    pub first_line: u64,
    pub lines: u64,
    /// The `seq` range of the lines that parse, where any do.
    pub first_seq: Option<u64>,
    pub last_seq: Option<u64>,
    pub epoch: u64,
}

impl Orphan {
    pub(crate) fn issue(&self) -> String {
        format!("orphan:{}:{}", self.segment, self.first_line)
    }
}

pub(crate) struct Verified {
    /// The history: each line (without newline) and its event.
    pub history: Vec<(String, Event)>,
    pub segments: Vec<SegmentState>,
    pub orphans: Vec<Orphan>,
    /// The highest epoch anywhere: segment names, history and orphans.
    pub max_epoch: u64,
    /// The hash the next event's `prev` must carry.
    pub last_hash: String,
    /// The segment holding the history's last line, when nothing (no
    /// orphan, no torn tail) follows it there.
    pub open_tail: Option<String>,
}

impl Verified {
    pub fn last_seq(&self) -> u64 {
        self.history.last().map_or(0, |(_, event)| event.seq)
    }

    pub fn last_epoch(&self) -> u64 {
        self.history.last().map_or(0, |(_, event)| event.epoch)
    }

    pub fn torn(&self) -> impl Iterator<Item = &SegmentState> {
        self.segments
            .iter()
            .filter(|segment| segment.torn_bytes > 0)
    }

    pub fn bytes(&self) -> u64 {
        self.segments.iter().map(|segment| segment.len).sum()
    }
}

/// The first event's `prev`: the SHA-256 of the manifest's `id`.
pub(crate) fn genesis(investigation: &str) -> String {
    sha256_hex(investigation.as_bytes())
}

/// Whether `event`, read from `line` in a segment of `segment_epoch`,
/// continues a chain at `next_seq` / `prev` no earlier than `min_epoch`.
fn chains(
    event: &Event,
    investigation: &str,
    segment_epoch: u64,
    next_seq: u64,
    prev: &str,
    min_epoch: u64,
) -> bool {
    let id_ok = event.id.parse::<EventId>().is_ok_and(|id| {
        id.investigation == investigation && id.epoch == event.epoch && id.seq == event.seq
    });
    id_ok
        && event.schema == SCHEMA
        && event.seq == next_seq
        && event.prev == prev
        && event.epoch == segment_epoch
        && event.epoch >= min_epoch
}

/// Read and verify every segment of one investigation.
pub(crate) fn verify(dir: &Path, investigation: &str) -> io::Result<Verified> {
    let files = list_segments(dir)?;
    let mut verified = Verified {
        history: Vec::new(),
        segments: Vec::new(),
        orphans: Vec::new(),
        max_epoch: 0,
        last_hash: genesis(investigation),
        open_tail: None,
    };
    let mut broken = false;
    // Epochs seen in orphaned material: a later segment resumes the
    // history only in a strictly newer epoch.
    let mut orphan_epoch = 0;
    for file in files {
        let bytes = fs::read(&file.path)?;
        let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let mut state = SegmentState {
            name: file.name.clone(),
            epoch: file.epoch,
            number: file.number,
            len: bytes.len() as u64,
            sha256: sha256_hex(&bytes),
            history_lines: 0,
            orphaned_lines: 0,
            torn_bytes: (bytes.len() - complete) as u64,
            first_seq: None,
        };
        verified.max_epoch = verified.max_epoch.max(file.epoch);
        let mut orphan: Option<Orphan> = None;
        let mut last_in_segment_is_history = false;
        let line_count = complete_lines(&bytes[..complete]) as usize;
        for (index, raw) in bytes[..complete]
            .split(|&b| b == b'\n')
            .take(line_count)
            .enumerate()
        {
            let parsed = std::str::from_utf8(raw)
                .ok()
                .and_then(|line| serde_json::from_str::<Event>(line).ok().map(|e| (line, e)));
            if let Some((_, event)) = &parsed {
                verified.max_epoch = verified.max_epoch.max(event.epoch);
            }
            let in_history = orphan.is_none()
                && parsed.as_ref().is_some_and(|(_, event)| {
                    let resumable = !broken || (index == 0 && file.epoch > orphan_epoch);
                    resumable
                        && chains(
                            event,
                            investigation,
                            file.epoch,
                            verified.last_seq() + 1,
                            &verified.last_hash,
                            verified.last_epoch(),
                        )
                });
            if in_history {
                let (line, event) = parsed.expect("checked above");
                broken = false;
                verified.last_hash = sha256_hex(line.as_bytes());
                verified.history.push((line.to_owned(), event));
                state.first_seq.get_or_insert(verified.last_seq());
                state.history_lines += 1;
                last_in_segment_is_history = true;
                continue;
            }
            broken = true;
            last_in_segment_is_history = false;
            orphan_epoch = orphan_epoch.max(file.epoch);
            let seq = parsed.as_ref().map(|(_, event)| event.seq);
            if let Some((_, event)) = &parsed {
                orphan_epoch = orphan_epoch.max(event.epoch);
            }
            state.orphaned_lines += 1;
            let run = orphan.get_or_insert_with(|| Orphan {
                segment: file.name.clone(),
                first_line: index as u64,
                lines: 0,
                first_seq: None,
                last_seq: None,
                epoch: file.epoch,
            });
            run.lines += 1;
            if let Some(seq) = seq {
                run.first_seq.get_or_insert(seq);
                run.last_seq = Some(seq);
            }
        }
        if last_in_segment_is_history {
            verified.open_tail = (state.torn_bytes == 0).then(|| file.name.clone());
        } else if state.len > 0 {
            verified.open_tail = None;
        }
        verified.orphans.extend(orphan);
        verified.segments.push(state);
    }
    Ok(verified)
}

#[allow(clippy::naive_bytecount)]
fn complete_lines(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|&&b| b == b'\n').count() as u64
}

/// The segment being appended to.
pub(crate) struct Active {
    pub name: String,
    pub file: File,
    pub len: u64,
    pub hasher: Sha256,
    pub mtime: std::time::SystemTime,
}

impl Active {
    /// Create a new segment file. It must not exist.
    pub fn create(dir: &Path, name: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(dir.join(name))?;
        File::open(dir)?.sync_all()?;
        let mtime = file.metadata()?.modified()?;
        Ok(Self {
            name: name.to_owned(),
            file,
            len: 0,
            hasher: Sha256::new(),
            mtime,
        })
    }

    /// Reopen an existing segment whose bytes are `content` to append.
    pub fn reopen(dir: &Path, name: &str) -> io::Result<Self> {
        let path = dir.join(name);
        let content = fs::read(&path)?;
        let file = OpenOptions::new().append(true).open(&path)?;
        let mtime = file.metadata()?.modified()?;
        let mut hasher = Sha256::new();
        hasher.update(&content);
        Ok(Self {
            name: name.to_owned(),
            file,
            len: content.len() as u64,
            hasher,
            mtime,
        })
    }

    pub fn write(&mut self, line: &[u8]) -> io::Result<()> {
        self.file.write_all(line)?;
        self.hasher.update(line);
        self.len += line.len() as u64;
        Ok(())
    }

    /// fsync, then move the mtime strictly forward so a same-tick append is
    /// never skipped by the mirror's `mtime <= prev` test.
    pub fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()?;
        let now = std::time::SystemTime::now();
        let next = self.mtime + std::time::Duration::from_micros(1);
        let mtime = now.max(next);
        self.file.set_modified(mtime)?;
        self.mtime = mtime;
        Ok(())
    }

    pub fn sha256(&self) -> String {
        hex::encode(self.hasher.clone().finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_names() {
        assert_eq!(segment_name(1, 1), "events-1-000001.jsonl");
        assert_eq!(parse_segment_name("events-1-000001.jsonl"), Some((1, 1)));
        assert_eq!(
            parse_segment_name("events-12-1234567.jsonl"),
            Some((12, 1_234_567))
        );
        assert_eq!(parse_segment_name("events-1-1.jsonl"), None);
        assert_eq!(parse_segment_name(".events-1-000001.jsonl"), None);
        assert_eq!(parse_segment_name("events-0-000001.jsonl"), None);
        assert_eq!(parse_segment_name("events-1-000001.jsonl.tmp"), None);
    }
}
