//! The automatic checks for plugin updates (`auto_update.plugins`,
//! DEVELOPING.md, Plugin packages): a new interactive shell starts `plugin
//! fetch` in the background when the last one is older than
//! `auto_update.frequency`, and the shell that sees what it found (in
//! `updates.toml`) at a prompt tells of the updates (`notify`) or asks
//! whether to apply them (`ask`).
//!
//! Files, next to `updates.toml` in the cache directory:
//!
//! - `auto-fetch.lock`, which the background fetch holds (`flock`), so that
//!   shells started together fetch once;
//! - `auto-fetch.attempt`, whose time is that of the last attempt, so that
//!   a fetch that failed (without a network) isn't tried again for a while;
//! - `updates-answer.toml` (`package::answered`): the commits skipped, and
//!   the time of the last answer.

use std::cell::Cell;
use std::time::SystemTime;

use super::package;
use super::ui::{Kind as Paint, Ui};
use crate::interactive::to_path;
use crate::shell::{ExecResult, Shell};
use crate::sys;

/// `auto_update.frequency` by default: a week.
const DEFAULT_FREQUENCY: u64 = 7 * 86400;

/// How long a failed attempt holds the next one back, at most.
const RETRY: u64 = 3 * 3600;

/// The command that applies the updates fetched, as shown to copy.
const UPDATE: &str = "plugin update --offline";

thread_local! {
    /// Whether this shell can tell of updates: interactive, with the line
    /// editor on a terminal.
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    /// The time of `updates.toml` when this shell last looked at it.
    static SEEN: Cell<Option<SystemTime>> = const { Cell::new(None) };
    /// Whether this shell hasn't looked at it yet: a new shell asks again
    /// after LATER.
    static NEW_SHELL: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    Notify,
    Ask,
}

fn mode(sh: &Shell) -> Mode {
    match sh.get_var(b"LUISH_AUTO_UPDATE_PLUGINS").as_deref() {
        Some(b"notify") => Mode::Notify,
        Some(b"ask") => Mode::Ask,
        _ => Mode::Off,
    }
}

/// `auto_update.frequency`, in seconds.
fn frequency(sh: &Shell) -> u64 {
    (sh.get_var(b"LUISH_AUTO_UPDATE_FREQUENCY"))
        .and_then(|v| crate::options::parse_age(&v))
        .unwrap_or(DEFAULT_FREQUENCY)
}

fn mtime(file: &[u8]) -> Option<SystemTime> {
    std::fs::metadata(to_path(file)).ok()?.modified().ok()
}

/// Whether the file `name` of the state was written less than `secs` ago.
fn recent(sh: &Shell, name: &str, secs: u64) -> bool {
    (package::state_path(sh, name))
        .and_then(|f| mtime(&f))
        .is_some_and(|t| t.elapsed().map_or(0, |d| d.as_secs()) < secs)
}

/// Whether a fetch is due: none succeeded in the last `freq` seconds, and
/// none was tried in the last `freq` or [`RETRY`], whichever is shorter.
fn due(sh: &Shell, freq: u64) -> bool {
    !recent(sh, "updates.toml", freq) && !recent(sh, "auto-fetch.attempt", freq.min(RETRY))
}

/// After the startup files of an interactive shell with the line editor on
/// a terminal: starts a fetch in the background if one is due. Otherwise
/// the first prompt tells of the updates found already.
pub fn start(sh: &mut Shell) {
    ENABLED.set(true);
    if mode(sh) == Mode::Off {
        return;
    }
    let freq = frequency(sh);
    if due(sh, freq) && spawn_fetch(sh, freq) {
        // Not the updates found before: those it finds, once it has.
        SEEN.set(package::updates_path(sh).and_then(|f| mtime(&f)));
    } else {
        NEW_SHELL.set(true);
    }
}

/// Starts `__luish_internal plugin auto-fetch FREQ` (see [`auto_fetch`]) in
/// a session of its own, with no terminal, as a grandchild, so that it is
/// neither a job nor the shell's to wait for.
fn spawn_fetch(sh: &Shell, freq: u64) -> bool {
    let exe = sh.self_exe();
    let script = format!("__luish_internal plugin auto-fetch {freq}");
    let argv = [b"luish".to_vec(), b"-c".to_vec(), script.into_bytes()];
    let env = sh.vars.environ();
    let Ok(pid) = sys::fork() else {
        return false;
    };
    if pid == 0 {
        if let Ok(0) = sys::fork() {
            // SAFETY: plain calls on our own process before execve.
            unsafe {
                libc::setsid();
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
                for sig in [
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGHUP,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                    libc::SIGPIPE,
                    libc::SIGCHLD,
                ] {
                    libc::signal(sig, libc::SIG_DFL);
                }
            }
            if let Ok(null) = sys::open(b"/dev/null", libc::O_RDWR, 0) {
                for fd in 0..3 {
                    if fd != null {
                        let _ = sys::dup2(null, fd);
                    }
                }
                if null > 2 {
                    sys::close(null);
                } else {
                    let _ = sys::dup_to_stdio(null, null);
                }
            }
            sys::close_fds_from(3);
            sys::execve(&exe, &argv, &env);
        }
        // SAFETY: leaving the child without running the shell's exit code.
        unsafe { libc::_exit(0) };
    }
    while matches!(sys::waitpid(pid, 0), Err(libc::EINTR)) {}
    true
}

struct FdGuard(i32);

impl Drop for FdGuard {
    fn drop(&mut self) {
        sys::close(self.0);
    }
}

/// `__luish_internal plugin auto-fetch FREQ`, which [`start`] runs in the
/// background: `plugin fetch -q`, if a fetch is still due once it holds the
/// lock (another shell's fetch may have run meanwhile), recording the
/// attempt first. Without the lock (another fetch is running), nothing.
pub fn auto_fetch(sh: &mut Shell, cmd: &[u8], freq: u64) -> ExecResult {
    let (Some(lock), Some(attempt)) = (
        package::state_path(sh, "auto-fetch.lock"),
        package::state_path(sh, "auto-fetch.attempt"),
    ) else {
        return Ok(1);
    };
    let dir = &lock[..lock.iter().rposition(|&c| c == b'/').unwrap_or(0)];
    let _ = std::fs::create_dir_all(to_path(dir));
    let Ok(fd) = sys::open(&lock, libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC, 0o600) else {
        return Ok(1);
    };
    let _guard = FdGuard(fd);
    // SAFETY: flock on our own fd, held until `_guard` closes it on return.
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 || !due(sh, freq) {
        return Ok(0);
    }
    let written = std::fs::write(to_path(&attempt), format!("{}\n", sys::getpid()))
        .and_then(|_| std::fs::File::options().write(true).open(to_path(&attempt)))
        .and_then(|f| f.set_modified(SystemTime::now()));
    if written.is_err() {
        return Ok(1);
    }
    package::fetch_updates(sh, cmd, &[], super::Trust::Never, true)
}

/// Before a prompt: if `updates.toml` changed since this shell last
/// looked, tells of the updates that it lists (`notify`), or asks whether
/// to apply them (`ask`): YES applies them, NO skips them (until there are
/// newer commits), and LATER (Enter) leaves them for a new shell. An answer
/// in one shell counts in the others, but a new shell asks again after
/// LATER; `notify` tells once.
pub fn prompt(sh: &mut Shell) {
    if !ENABLED.get() {
        return;
    }
    let mode = mode(sh);
    if mode == Mode::Off {
        return;
    }
    let Some(t) = package::updates_path(sh).and_then(|f| mtime(&f)) else {
        return;
    };
    // Keys typed ahead would answer: not now.
    if SEEN.get() == Some(t) || crate::interactive::typed_ahead() {
        return;
    }
    SEEN.set(Some(t));
    let new_shell = NEW_SHELL.replace(false);
    let answered = (package::state_path(sh, "updates-answer.toml"))
        .and_then(|f| mtime(&f))
        .is_some_and(|a| a >= t);
    if answered && !(new_shell && mode == Mode::Ask) {
        return;
    }
    let ui = Ui::new(sh);
    let Some((lines, age)) = package::pending_updates(sh, &ui) else {
        return;
    };
    let head = format!("Plugin updates, fetched {}:", package::ago(age));
    let mut out = ui.line(&[(Paint::Update, &head)]) + lines.as_str();
    let command = format!("    {}\n", ui.paint(Paint::Name, UPDATE));
    if mode == Mode::Notify {
        out.push_str("To update, run:\n");
        out.push_str(&command);
        sys::write_all(2, out.as_bytes());
        let _ = package::answered(sh, false);
        return;
    }
    out.push_str("Update now? [y]es, [n]o (not until there are newer ones), [L]ater: ");
    sys::write_all(2, out.as_bytes());
    let key = crate::interactive::read_key();
    let (word, after) = match key {
        Some(b'y' | b'Y') => ("yes", None),
        Some(b'n' | b'N') => ("no", Some("Skipped. To update anyway, run:")),
        _ => ("later", Some("Asking again in a new shell. To update now, run:")),
    };
    sys::write_all(2, format!("{word}\n").as_bytes());
    match after {
        None => {
            if matches!(
                package::sync(sh, b"plugin", Some(&[]), super::Trust::Always, false),
                Ok(0)
            ) {
                let note = ui.line(&[(Paint::Dim, "New shells load the new versions.")]);
                sys::write_all(2, note.as_bytes());
            }
        }
        Some(text) => {
            let _ = package::answered(sh, word == "no");
            sys::write_all(2, format!("{text}\n{command}").as_bytes());
        }
    }
}
