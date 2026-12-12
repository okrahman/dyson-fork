//! Terminals: a shell on a pseudo-terminal that outlives its browser tabs.
//!
//! The shell is herdr when the image has it, started in a transient systemd
//! scope of its own, so herdr's server and the agents in its panes outlive
//! Glitch restarts too; otherwise a login bash. Output is kept as
//! scrollback (the latest 256 KiB) and replayed to every socket that
//! attaches, so a reload or a second tab picks up where the first left off.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc;

pub const SCROLLBACK: usize = 256 * 1024;
pub const LIMIT: usize = 8;
/// Chunks queued for one attached socket. A socket that falls this far
/// behind is detached (it reconnects and replays the scrollback).
pub const CLIENT_QUEUE: usize = 256;
const HERDR: &str = "/usr/local/bin/herdr";
const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
/// How long a closed terminal's process group gets to exit on SIGHUP
/// before it is killed.
const KILL_AFTER: Duration = Duration::from_secs(5);

/// What a terminal sends an attached socket.
#[derive(Debug, PartialEq, Eq)]
pub enum Chunk {
    Data(Vec<u8>),
    /// The shell has exited.
    End,
}

struct Inner {
    scrollback: Vec<u8>,
    clients: Vec<mpsc::Sender<Chunk>>,
    alive: bool,
    /// Closed by the user but its processes have not all exited yet. It
    /// stays tracked (and counts against [`LIMIT`]) until they have.
    closing: bool,
}

pub struct Terminal {
    pub id: String,
    pub created_at: f64,
    pgid: i32,
    master: Mutex<File>,
    inner: Mutex<Inner>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TerminalView {
    pub id: String,
    pub created_at: f64,
    pub alive: bool,
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Own a freshly returned fd, or fail with the errno it reported.
fn owned(fd: RawFd) -> std::io::Result<File> {
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the caller just received this fd and nothing else owns it.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Mark `file` close-on-exec, so an unrelated fork and exec in another
/// thread cannot inherit it.
fn set_cloexec(file: &File) -> std::io::Result<()> {
    // SAFETY: fcntl on an fd this function was given to guard.
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Duplicate a descriptor with close-on-exec already set on the copy.
///
/// `File::try_clone` uses `dup`, and the copy is inheritable until a second
/// `fcntl` lands. During that gap any unrelated child forked by another
/// thread keeps the descriptor past exec, which is the same lifetime leak the
/// pty open closes. `F_DUPFD_CLOEXEC` is the atomic form and libc defines it
/// for every Unix target this crate builds for (Linux, Android, macOS and the
/// BSDs), so the copy is never inheritable.
fn dup_cloexec(fd: RawFd) -> std::io::Result<File> {
    // SAFETY: F_DUPFD_CLOEXEC returns a new fd or -1.
    owned(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) })
}

/// Open a pty whose master and slave are close-on-exec from the moment they
/// exist, sized before the shell starts: herdr refuses a 0x0 grid.
///
/// The slave must never be inheritable by anything except the shell it is
/// handed to. A leaked slave keeps the master from reporting end of file, so
/// the terminal would stay `alive`, hold its [`LIMIT`] slot and never send
/// [`Chunk::End`], long after its own process exited.
#[cfg(target_os = "linux")]
fn open_pty(size: &libc::winsize) -> std::io::Result<(File, File)> {
    // SAFETY: posix_openpt returns a new fd or -1; the flags are constants.
    let master =
        owned(unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) })?;
    // SAFETY: both calls only act on the pty master this function owns.
    if unsafe { libc::grantpt(master.as_raw_fd()) } != 0
        || unsafe { libc::unlockpt(master.as_raw_fd()) } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: TIOCGPTPEER returns the slave for this master without a path
    // lookup, and applies O_CLOEXEC to the fd it returns.
    let slave = owned(unsafe {
        libc::ioctl(
            master.as_raw_fd(),
            libc::TIOCGPTPEER as _,
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        )
    });
    let slave = match slave {
        Ok(slave) => slave,
        // Kernels before 4.13 have no TIOCGPTPEER; the name is opened with
        // O_CLOEXEC instead, which keeps the same guarantee.
        Err(_) => open_slave_by_name(&master)?,
    };
    // Both were created with O_CLOEXEC; re-assert it so a kernel that ignored
    // the flag cannot leak the descriptor to another child.
    set_cloexec(&master)?;
    set_cloexec(&slave)?;
    set_winsize(&master, size)?;
    Ok((master, slave))
}

#[cfg(not(target_os = "linux"))]
fn open_pty(size: &libc::winsize) -> std::io::Result<(File, File)> {
    let (mut master_fd, mut slave_fd) = (-1, -1);
    let mut size = *size;
    // SAFETY: openpty writes two fds into the out-pointers; the size is read
    // only.
    let rc = unsafe {
        libc::openpty(
            &raw mut master_fd,
            &raw mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut size,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: openpty just returned both fds, owned by nothing else.
    let (master, slave) = unsafe { (File::from_raw_fd(master_fd), File::from_raw_fd(slave_fd)) };
    // No atomic equivalent on these platforms: close the gap by marking both
    // descriptors before anything can be spawned.
    set_cloexec(&master)?;
    set_cloexec(&slave)?;
    Ok((master, slave))
}

#[cfg(target_os = "linux")]
fn open_slave_by_name(master: &File) -> std::io::Result<File> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    // The C character type is platform-defined: signed on x86-64 Linux,
    // unsigned on AArch64. `ptsname_r` and `CStr::from_ptr` require this
    // exact pointee type.
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: ptsname_r writes at most `name.len()` bytes.
    let rc = unsafe { libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len()) };
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc));
    }
    // SAFETY: ptsname_r wrote a NUL-terminated string into `name`.
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(name.to_bytes()));
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(target_os = "linux")]
fn set_winsize(master: &File, size: &libc::winsize) -> std::io::Result<()> {
    // SAFETY: TIOCSWINSZ reads a winsize from a valid pointer.
    let rc = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, size) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// herdr when installed, in its own systemd scope when systemd is there;
/// else a login bash.
pub fn default_shell() -> Vec<String> {
    let executable = |p: &str| {
        std::fs::metadata(p)
            .is_ok_and(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0)
    };
    match (executable(HERDR), executable(SYSTEMD_RUN)) {
        (true, true) => [SYSTEMD_RUN, "--scope", "--quiet", "--collect", HERDR]
            .map(String::from)
            .to_vec(),
        (true, false) => vec![HERDR.into()],
        _ => vec!["/bin/bash".into(), "-l".into()],
    }
}

impl Terminal {
    fn spawn(argv: &[String], cwd: &PathBuf, cols: u16, rows: u16) -> std::io::Result<Arc<Self>> {
        let (master, slave) = open_pty(&winsize(cols, rows))?;
        let mut command = Command::new(&argv[0]);
        crate::launcher_env::configure_terminal_command(&mut command);
        // Every descriptor the parent keeps is close-on-exec, so no unrelated
        // child can inherit the pty. The child's own stdio gets fresh fds from
        // `dup2` during spawn, which clears the flag on 0, 1 and 2.
        command
            .args(&argv[1..])
            .current_dir(cwd)
            .stdin(dup_cloexec(slave.as_raw_fd())?)
            .stdout(dup_cloexec(slave.as_raw_fd())?)
            .stderr(dup_cloexec(slave.as_raw_fd())?);
        drop(slave);
        // SAFETY: only async-signal-safe calls between fork and exec: a new
        // session, with the pty (stdin) as its controlling terminal.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        drop(command);
        let reader = dup_cloexec(master.as_raw_fd())?;
        let terminal = Arc::new(Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            created_at: crate::runs::now(),
            pgid: child.id() as i32,
            master: Mutex::new(master),
            inner: Mutex::new(Inner {
                scrollback: Vec::new(),
                clients: Vec::new(),
                alive: true,
                closing: false,
            }),
        });
        let pump = Arc::clone(&terminal);
        std::thread::spawn(move || {
            pump.pump(reader);
            let _ = child.wait();
        });
        Ok(terminal)
    }

    fn pump(&self, mut reader: File) {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            // EIO once the shell and everything holding the pty have exited.
            let n = reader.read(&mut buf).unwrap_or(0);
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if n == 0 {
                inner.alive = false;
                for client in inner.clients.drain(..) {
                    // A full queue just closes: the socket sees the end.
                    let _ = client.try_send(Chunk::End);
                }
                return;
            }
            inner.scrollback.extend_from_slice(&buf[..n]);
            let excess = inner.scrollback.len().saturating_sub(SCROLLBACK);
            inner.scrollback.drain(..excess);
            // A socket whose queue is full is detached rather than left
            // to queue without bound; it reconnects and replays.
            inner
                .clients
                .retain(|client| client.try_send(Chunk::Data(buf[..n].to_vec())).is_ok());
        }
    }

    /// The scrollback, then everything the shell writes, until it ends.
    pub fn attach(&self) -> mpsc::Receiver<Chunk> {
        let (tx, rx) = mpsc::channel(CLIENT_QUEUE);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.scrollback.is_empty() {
            let _ = tx.try_send(Chunk::Data(inner.scrollback.clone()));
        }
        if inner.alive {
            inner.clients.push(tx);
        } else {
            let _ = tx.try_send(Chunk::End);
        }
        rx
    }

    pub fn write(&self, data: &[u8]) {
        if self.alive() {
            let _ = self
                .master
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .write_all(data);
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if self.alive() && (1..=1000).contains(&cols) && (1..=1000).contains(&rows) {
            let size = winsize(cols, rows);
            let master = self.master.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: TIOCSWINSZ reads a winsize from a valid pointer.
            unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
        }
    }

    pub fn alive(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).alive
    }

    fn closing(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).closing
    }

    /// SIGHUP the shell's process group, then SIGKILL it if it is still
    /// there after `kill_after` (a shell or multiplexer client that
    /// ignores the hangup would otherwise keep running, untracked, with
    /// the pty).
    fn hang_up(self: &Arc<Self>, kill_after: Duration) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.alive {
                return;
            }
            inner.closing = true;
        }
        // SAFETY: the shell leads its own session and process group.
        unsafe { libc::kill(-self.pgid, libc::SIGHUP) };
        let terminal = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(kill_after);
            if terminal.alive() {
                // SAFETY: as above; the group outlived its SIGHUP.
                unsafe { libc::kill(-terminal.pgid, libc::SIGKILL) };
            }
        });
    }

    pub fn view(&self) -> TerminalView {
        TerminalView {
            id: self.id.clone(),
            created_at: self.created_at,
            alive: self.alive(),
        }
    }
}

pub struct Terminals {
    argv: Vec<String>,
    cwd: PathBuf,
    all: Mutex<HashMap<String, Arc<Terminal>>>,
    kill_after: Duration,
}

impl Terminals {
    pub fn new(argv: Vec<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            argv,
            cwd: cwd.into(),
            all: Mutex::new(HashMap::new()),
            kill_after: KILL_AFTER,
        }
    }

    /// Open browser connections across all terminals (update activity probe).
    pub fn attached_clients(&self) -> usize {
        self.all
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|terminal| {
                terminal
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clients
                    .iter()
                    .filter(|tx| !tx.is_closed())
                    .count()
            })
            .sum()
    }

    /// Live terminals, oldest first; ended ones are dropped, closing ones
    /// are not shown.
    pub fn list(&self) -> Vec<TerminalView> {
        let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, t| t.alive());
        let mut views: Vec<_> = all
            .values()
            .filter(|t| !t.closing())
            .map(|t| t.view())
            .collect();
        views.sort_by(|a, b| a.created_at.total_cmp(&b.created_at));
        views
    }

    pub fn create(&self, cols: u16, rows: u16) -> Result<TerminalView, String> {
        if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
            return Err("Bad terminal size".into());
        }
        // Count, spawn and insert under one lock so concurrent creates
        // cannot all pass the check. Closing terminals still count: their
        // processes are still running. (Spawning is a fork and exec.)
        let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, t| t.alive());
        if all.len() >= LIMIT {
            return Err(format!("At most {LIMIT} terminals"));
        }
        let terminal = Terminal::spawn(&self.argv, &self.cwd, cols, rows)
            .map_err(|e| format!("Could not start a terminal: {e}"))?;
        let view = terminal.view();
        all.insert(terminal.id.clone(), terminal);
        Ok(view)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        self.all
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|t| !t.closing())
            .cloned()
    }

    /// End a terminal. It stays tracked until its processes have exited
    /// (see [`Terminal::hang_up`]); `list` and `get` no longer show it.
    pub fn close(&self, id: &str) -> Option<TerminalView> {
        let terminal = self.get(id)?;
        terminal.hang_up(self.kill_after);
        Some(terminal.view())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::Duration;

    /// Longer than [`KILL_AFTER`], so a forced kill still lands inside it.
    const END_WATCHDOG: Duration = Duration::from_secs(20);

    async fn read_until(rx: &mut mpsc::Receiver<Chunk>, needle: &[u8]) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(Chunk::Data(data))) => out.extend(data),
                Ok(Some(Chunk::End) | None) => return (out, true),
                Err(_) => return (out, false),
            }
            if out.windows(needle.len()).any(|w| w == needle) {
                return (out, false);
            }
        }
    }

    /// Drain output until the terminal reports its end, or the guard expires.
    async fn wait_end(rx: &mut mpsc::Receiver<Chunk>, guard: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + guard;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(Chunk::Data(_))) => continue,
                Ok(Some(Chunk::End) | None) => return true,
                Err(_) => return false,
            }
        }
    }

    fn is_cloexec(file: &File) -> bool {
        // SAFETY: F_GETFD only reads flags from a valid fd.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
        flags >= 0 && flags & libc::FD_CLOEXEC != 0
    }

    #[test]
    fn both_pty_descriptors_are_close_on_exec() {
        let (master, slave) = open_pty(&winsize(80, 24)).unwrap();
        assert!(
            is_cloexec(&master),
            "the master is inheritable by an unrelated exec"
        );
        assert!(
            is_cloexec(&slave),
            "the slave is inheritable by an unrelated exec"
        );
    }

    #[test]
    fn duplicated_descriptors_are_close_on_exec() {
        let (master, _slave) = open_pty(&winsize(80, 24)).unwrap();
        let duplicate = dup_cloexec(master.as_raw_fd()).unwrap();
        assert!(
            is_cloexec(&duplicate),
            "a duplicate is inheritable by an unrelated exec"
        );
    }

    /// Regression: the slave used to be created inheritable. Any child forked
    /// by another thread during that window kept it past exec, so the master
    /// never reported end of file and the terminal held its slot forever.
    #[test]
    fn an_unrelated_child_cannot_hold_a_pty_open() {
        let (master, slave) = open_pty(&winsize(80, 24)).unwrap();
        // This is the window the terminal used to leak in: the slave exists
        // and is not yet the shell's stdio.
        let mut unrelated = Command::new("/bin/sh")
            .args(["-c", "sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        drop(slave);
        let mut pty = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one pollfd with a valid fd; the call only writes revents.
        let ready = unsafe { libc::poll(&mut pty, 1, 2_000) };
        let unrelated_still_running = unrelated.try_wait().unwrap().is_none();
        let _ = unrelated.kill();
        let _ = unrelated.wait();
        assert!(
            unrelated_still_running,
            "the dummy child exited before the guard ran; the test proves nothing"
        );
        assert!(
            ready > 0,
            "the unrelated child kept the pty slave open after the parent dropped it"
        );
    }

    #[tokio::test]
    async fn a_shell_is_sized_survives_reattach_and_hangs_up() {
        let temp = tempfile::tempdir().unwrap();
        let terminals = Terminals::new(vec!["/bin/sh".into()], temp.path());
        let view = terminals.create(100, 30).unwrap();
        let terminal = terminals.get(&view.id).unwrap();
        let mut first = terminal.attach();
        terminal.write(b"echo glitch-$((40+2)); stty size\n");
        let (out, _) = read_until(&mut first, b"30 100").await;
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("glitch-42"));
        assert!(text.contains("30 100"), "the shell did not start at 100x30");
        terminal.resize(90, 20);
        terminal.write(b"stty size\n");
        let (resized, _) = read_until(&mut first, b"20 90").await;
        assert!(
            String::from_utf8_lossy(&resized).contains("20 90"),
            "the resize did not reach the shell"
        );
        drop(first);
        // A second attach gets the scrollback first.
        let mut second = terminal.attach();
        let (replay, _) = read_until(&mut second, b"glitch-42").await;
        assert!(String::from_utf8_lossy(&replay).contains("glitch-42"));
        assert_eq!(terminals.list().len(), 1);
        terminals.close(&view.id).unwrap();
        assert!(
            wait_end(&mut second, END_WATCHDOG).await,
            "the closed terminal never reported its end"
        );
        assert!(terminals.get(&view.id).is_none());
    }

    /// MEM-04: a socket that stops reading must not queue a fast shell's
    /// output without bound; it is dropped once its queue is full.
    #[tokio::test]
    async fn a_client_that_stops_reading_has_a_bounded_queue() {
        let temp = tempfile::tempdir().unwrap();
        let terminals = Terminals::new(
            vec!["/bin/sh".into(), "-c".into(), "yes glitch".into()],
            temp.path(),
        );
        let view = terminals.create(80, 24).unwrap();
        let terminal = terminals.get(&view.id).unwrap();
        let mut stalled = terminal.attach();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut queued = 0usize;
        while let Ok(_chunk) = stalled.try_recv() {
            queued += 1;
            if queued > 100_000 {
                break;
            }
        }
        terminals.close(&view.id);
        assert!(queued <= CLIENT_QUEUE + 1, "{queued} chunks queued");
    }

    /// A shell that ignores SIGHUP used to be dropped from tracking on
    /// close and keep running with its pty, uncounted by LIMIT.
    #[tokio::test]
    async fn a_closed_terminal_that_ignores_the_hangup_is_killed_and_counted_until_then() {
        let temp = tempfile::tempdir().unwrap();
        let mut terminals = Terminals::new(
            vec![
                "/bin/sh".into(),
                "-c".into(),
                // A builtin loop, so the trap is armed before `ready` is
                // printed and nothing but the shell itself holds the pty.
                "trap '' HUP; echo ready; while :; do :; done".into(),
            ],
            temp.path(),
        );
        terminals.kill_after = Duration::from_millis(300);
        let view = terminals.create(80, 24).unwrap();
        let terminal = terminals.get(&view.id).unwrap();
        let mut events = terminal.attach();
        let (seen, ended) = read_until(&mut events, b"ready").await;
        let acknowledged = seen.windows(b"ready".len()).any(|w| w == b"ready");
        if !acknowledged || ended {
            // Leave nothing running when readiness fails: closing hangs the
            // shell up and the guard waits for it to be reaped.
            terminals.close(&view.id);
            let _ = wait_end(&mut events, END_WATCHDOG).await;
            panic!(
                "the shell never armed its trap and printed ready (ended: {ended}): {:?}",
                String::from_utf8_lossy(&seen)
            );
        }
        terminals.close(&view.id).unwrap();
        assert!(
            terminals.list().is_empty(),
            "closing terminals are not listed"
        );
        assert_eq!(
            terminals.all.lock().unwrap().len(),
            1,
            "a closing terminal is still tracked (and counts against LIMIT)"
        );
        assert!(
            wait_end(&mut events, END_WATCHDOG).await,
            "the shell ignoring SIGHUP was never killed"
        );
        assert!(!terminal.alive());
        assert!(terminals.list().is_empty());
        assert!(terminals.all.lock().unwrap().is_empty());
    }

    /// Concurrent creates used to all pass the LIMIT check before any
    /// of them inserted.
    #[test]
    fn concurrent_creates_never_exceed_the_limit() {
        let temp = tempfile::tempdir().unwrap();
        let terminals = Arc::new(Terminals::new(
            vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
            temp.path(),
        ));
        let barrier = Arc::new(std::sync::Barrier::new(LIMIT * 3));
        let handles: Vec<_> = (0..LIMIT * 3)
            .map(|_| {
                let terminals = Arc::clone(&terminals);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    terminals.create(80, 24).is_ok()
                })
            })
            .collect();
        let created = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        let ids: Vec<String> = terminals.list().into_iter().map(|v| v.id).collect();
        for id in &ids {
            terminals.close(id);
        }
        assert!(
            created <= LIMIT,
            "{created} terminals created, limit {LIMIT}"
        );
    }

    #[test]
    fn sizes_are_bounded() {
        let terminals = Terminals::new(vec!["/bin/sh".into()], "/");
        assert!(terminals.create(0, 30).is_err());
        assert!(terminals.create(80, 5000).is_err());
    }
}
