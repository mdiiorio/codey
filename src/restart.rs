//! Restarting `Codey.app` into a newly installed binary without ending the
//! shells in its Terminal tabs.
//!
//! `scripts/bundle.sh --install` puts the new bundle in place and sends the
//! running app SIGUSR1. The app saves its windows as it does when it quits,
//! then `exec`s its own executable (now the new binary) in the same process.
//! The process keeps its id, so the shells stay its children, and the ptys'
//! file descriptors stay open: the app clears their close-on-exec flag and
//! lists them, with each shell's process id, in `CODEY_RESTART`. The new
//! binary brings the windows back as at any launch and gives each its
//! terminal back from that list instead of starting a shell.

use std::os::fd::RawFd;
use std::path::PathBuf;

/// The environment variable that carries the terminals across `exec`.
pub const ENV: &str = "CODEY_RESTART";

/// One window's terminal, kept across the restart.
#[derive(Debug, Clone, PartialEq)]
pub struct Terminal {
    /// The window's listed directory, canonical: how the new binary finds it.
    pub dir: PathBuf,
    /// The pty's master side.
    pub fd: RawFd,
    /// The shell's process id.
    pub pid: i32,
    /// Columns and lines the pty was last told.
    pub size: (usize, usize),
    /// The Terminal tab was the one shown.
    pub shown: bool,
}

/// The value of [`ENV`]: one terminal per line, `fd pid columns lines shown dir`.
/// A directory with a line break in it can't be written, so its terminal is left out.
pub fn encode(terminals: &[Terminal]) -> String {
    let mut out = String::new();
    for t in terminals {
        let Some(dir) = t.dir.to_str().filter(|d| !d.contains('\n')) else { continue };
        out.push_str(&format!("{} {} {} {} {} {dir}\n", t.fd, t.pid, t.size.0, t.size.1, u8::from(t.shown)));
    }
    out
}

/// Read [`encode`]'s value, skipping lines it can't read.
pub fn decode(value: &str) -> Vec<Terminal> {
    value
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(6, ' ');
            let mut next = || parts.next();
            let fd = next()?.parse().ok()?;
            let pid = next()?.parse().ok()?;
            let size = (next()?.parse().ok()?, next()?.parse().ok()?);
            let shown = next()? == "1";
            let dir = PathBuf::from(next()?);
            Some(Terminal { dir, fd, pid, size, shown })
        })
        .collect()
}

/// Take the terminals handed over by the binary this one replaced, and
/// remove [`ENV`] so that shells started from now on don't see it.
/// Call it before any thread starts.
pub fn take() -> Vec<Terminal> {
    let Some(value) = std::env::var_os(ENV) else { return Vec::new() };
    // SAFETY: called at startup, before the app starts any thread that could read the environment.
    unsafe { std::env::remove_var(ENV) };
    decode(&value.to_string_lossy())
}

/// SIGUSR1 asks for a restart: `on_signal` runs on a thread of its own each
/// time it arrives.
pub fn listen(on_signal: impl Fn() + Send + 'static) -> std::io::Result<()> {
    use std::io::Read as _;
    let (sender, mut receiver) = std::os::unix::net::UnixStream::pair()?;
    signal_hook::low_level::pipe::register(signal_hook::consts::SIGUSR1, sender)?;
    std::thread::Builder::new().name("restart signal".into()).spawn(move || {
        let mut byte = [0u8; 1];
        while receiver.read(&mut byte).is_ok_and(|n| n > 0) {
            on_signal();
        }
    })?;
    Ok(())
}

/// Replace this process's program with its executable as it is on disk now,
/// keeping `terminals`' file descriptors open for it. Returns only if that fails.
pub fn exec(terminals: &[Terminal]) -> std::io::Error {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return err,
    };
    for t in terminals {
        // SAFETY: `fcntl` on a descriptor number has no memory effects; a bad one fails with EBADF.
        let flags = unsafe { libc::fcntl(t.fd, libc::F_GETFD) };
        if flags < 0 || unsafe { libc::fcntl(t.fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0 {
            return std::io::Error::last_os_error();
        }
    }
    use std::os::unix::process::CommandExt as _;
    // `exec` keeps the process (its id, its children, the descriptors
    // without close-on-exec) and replaces everything else. The app starts
    // as macOS starts it: no arguments, stdin not a terminal.
    let mut command = std::process::Command::new(&exe);
    command.env(ENV, encode(terminals)).stdin(std::process::Stdio::null());
    // SAFETY: the hook only calls `sigprocmask`, which is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            // The new program starts with nothing blocked, whatever this thread blocked.
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    command.exec()
}

/// A terminal handed over with no window to take it: hang up its shell and
/// close its pty.
pub fn abandon(t: &Terminal) {
    // SAFETY: signalling this process's own child and closing a descriptor nothing else owns.
    unsafe {
        libc::kill(t.pid, libc::SIGHUP);
        libc::close(t.fd);
    }
}

/// Whether the descriptor is open, for a terminal handed over.
pub fn is_open(fd: RawFd) -> bool {
    // SAFETY: as in `exec`.
    unsafe { libc::fcntl(fd, libc::F_GETFD) >= 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_survive_encoding() {
        let terminals = vec![
            Terminal { dir: "/Users/me/Code/my app".into(), fd: 12, pid: 4321, size: (120, 40), shown: true },
            Terminal { dir: "/tmp/x".into(), fd: 15, pid: 99, size: (80, 24), shown: false },
        ];
        assert_eq!(decode(&encode(&terminals)), terminals);
    }

    #[test]
    fn unreadable_lines_are_skipped() {
        let value = "12 4321 120 40 1 /a\nnot a terminal\n13 x 80 24 0 /b\n14 5 80 24 0 /c d\n";
        let dirs: Vec<_> = decode(value).into_iter().map(|t| t.dir).collect();
        assert_eq!(dirs, [PathBuf::from("/a"), PathBuf::from("/c d")]);
    }

    #[test]
    fn a_directory_with_a_line_break_is_left_out() {
        let t = Terminal { dir: "/a\nb".into(), fd: 3, pid: 1, size: (80, 24), shown: false };
        assert_eq!(encode(&[t]), "");
    }
}
