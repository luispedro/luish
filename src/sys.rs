//! Thin wrappers around the system calls the shell uses. Everything here
//! works on byte strings and raw fds.

use std::ffi::{CStr, CString};

pub fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub fn strerror(e: i32) -> String {
    let mut buf = [0 as libc::c_char; 256];
    // SAFETY: XSI `strerror_r` writes a NUL-terminated message into `buf`.
    let rc = unsafe { libc::strerror_r(e, buf.as_mut_ptr(), buf.len()) };
    if rc == 0 || rc == libc::ERANGE {
        buf[buf.len() - 1] = 0;
        // SAFETY: `buf` is NUL-terminated.
        let s = unsafe { CStr::from_ptr(buf.as_ptr()).to_string_lossy() };
        if !s.is_empty() {
            return s.into_owned();
        }
    }
    format!("Unknown error {e}")
}

pub fn cstr(s: &[u8]) -> CString {
    CString::new(s.iter().copied().filter(|&c| c != 0).collect::<Vec<u8>>()).unwrap()
}

/// Writes all of `data`, retrying on EINTR. Returns false on error.
pub fn write_all(fd: i32, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        // SAFETY: writing from a valid buffer.
        let n = unsafe { libc::write(fd, data.as_ptr() as *const _, data.len()) };
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            return false;
        }
        if n == 0 {
            return false;
        }
        data = &data[n as usize..];
    }
    true
}

/// `read(2)`, retrying on EINTR unless `interruptible`.
pub fn read(fd: i32, buf: &mut [u8], interruptible: bool) -> Result<usize, i32> {
    loop {
        // SAFETY: reading into a valid buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = errno();
        if e != libc::EINTR || interruptible {
            return Err(e);
        }
    }
}

pub fn exit(status: i32) -> ! {
    // SAFETY: terminating the process.
    unsafe { libc::_exit(status & 0xff) }
}

pub fn getppid() -> i32 {
    // SAFETY: always succeeds.
    unsafe { libc::getppid() }
}

pub fn getuid() -> u32 {
    // SAFETY: always succeeds.
    unsafe { libc::getuid() }
}

pub fn getgid() -> u32 {
    // SAFETY: always succeeds.
    unsafe { libc::getgid() }
}

pub fn geteuid() -> u32 {
    // SAFETY: always succeeds.
    unsafe { libc::geteuid() }
}

pub fn getegid() -> u32 {
    // SAFETY: always succeeds.
    unsafe { libc::getegid() }
}

/// Seconds since the epoch.
pub fn now() -> i64 {
    // SAFETY: a null argument is allowed.
    unsafe { libc::time(std::ptr::null_mut()) as i64 }
}

/// The process's peak resident set size so far, in KiB.
#[cfg(feature = "plugins")]
pub fn max_rss() -> u64 {
    // SAFETY: getrusage only writes to the struct it is given.
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut ru);
        ru.ru_maxrss as u64
    }
}

pub fn getcwd() -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    std::env::current_dir().ok().map(|p| p.as_os_str().as_bytes().to_vec())
}

/// `realpath(3)`: the absolute path with symbolic links, `.` and `..`
/// resolved, if the file exists.
pub fn realpath(path: &[u8]) -> Option<Vec<u8>> {
    let c = cstr(path);
    // SAFETY: valid path; with a null buffer, realpath allocates the result,
    // which is freed after copying.
    unsafe {
        let p = libc::realpath(c.as_ptr(), std::ptr::null_mut());
        if p.is_null() {
            return None;
        }
        let r = std::ffi::CStr::from_ptr(p).to_bytes().to_vec();
        libc::free(p.cast());
        Some(r)
    }
}

pub fn stat(path: &[u8]) -> Option<libc::stat> {
    let c = cstr(path);
    // SAFETY: valid path and output buffer.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        (libc::stat(c.as_ptr(), &mut st) == 0).then_some(st)
    }
}

pub fn fstat(fd: i32) -> Option<libc::stat> {
    // SAFETY: valid output buffer.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        (libc::fstat(fd, &mut st) == 0).then_some(st)
    }
}

pub fn lstat(path: &[u8]) -> Option<libc::stat> {
    let c = cstr(path);
    // SAFETY: valid path and output buffer.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        (libc::lstat(c.as_ptr(), &mut st) == 0).then_some(st)
    }
}

pub fn same_file(a: &[u8], b: &[u8]) -> bool {
    match (stat(a), stat(b)) {
        (Some(x), Some(y)) => x.st_dev == y.st_dev && x.st_ino == y.st_ino,
        _ => false,
    }
}

pub fn is_dir(path: &[u8]) -> bool {
    stat(path).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFDIR)
}

pub fn access(path: &[u8], mode: i32) -> bool {
    let c = cstr(path);
    // SAFETY: valid path.
    unsafe { libc::access(c.as_ptr(), mode) == 0 }
}

/// `open(2)`; returns the fd or errno.
pub fn open(path: &[u8], flags: i32, mode: u32) -> Result<i32, i32> {
    let c = cstr(path);
    loop {
        // SAFETY: valid path.
        let fd = unsafe { libc::open(c.as_ptr(), flags | libc::O_CLOEXEC, mode) };
        if fd >= 0 {
            return Ok(fd);
        }
        let e = errno();
        if e != libc::EINTR {
            return Err(e);
        }
    }
}

/// Creates a file named `prefix` followed by six random characters, with
/// mode 0600 and close-on-exec (`mkostemp`). Returns the fd and the path.
pub fn mkstemp(prefix: &[u8]) -> Result<(i32, Vec<u8>), i32> {
    let mut template = prefix.to_vec();
    template.extend_from_slice(b"XXXXXX\0");
    // SAFETY: template is a writable, NUL-terminated buffer.
    let fd = unsafe { libc::mkostemp(template.as_mut_ptr() as *mut libc::c_char, libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(errno());
    }
    template.pop();
    Ok((fd, template))
}

/// Creates a directory named `prefix` followed by six random characters,
/// with mode 0700 (`mkdtemp`). Returns its path.
#[cfg(feature = "plugins")]
pub fn mkdtemp(prefix: &[u8]) -> Result<Vec<u8>, i32> {
    let mut template = prefix.to_vec();
    template.extend_from_slice(b"XXXXXX\0");
    // SAFETY: template is a writable, NUL-terminated buffer.
    let p = unsafe { libc::mkdtemp(template.as_mut_ptr() as *mut libc::c_char) };
    if p.is_null() {
        return Err(errno());
    }
    template.pop();
    Ok(template)
}

pub fn unlink(path: &[u8]) {
    let c = cstr(path);
    // SAFETY: valid path.
    unsafe {
        libc::unlink(c.as_ptr());
    }
}

pub fn close(fd: i32) {
    // SAFETY: closing an fd we own.
    unsafe {
        libc::close(fd);
    }
}

pub fn dup2(from: i32, to: i32) -> Result<(), i32> {
    loop {
        // SAFETY: plain dup2.
        if unsafe { libc::dup2(from, to) } >= 0 {
            return Ok(());
        }
        let e = errno();
        if e != libc::EINTR {
            return Err(e);
        }
    }
}

/// Moves a newly opened (close-on-exec) `fd` onto `target` so that it is
/// inherited by children: if `fd != target`, duplicates and closes `fd`;
/// if `fd == target`, clears `FD_CLOEXEC`.
pub fn dup_to_stdio(fd: i32, target: i32) -> Result<(), i32> {
    if fd != target {
        let r = dup2(fd, target);
        close(fd);
        r
    } else {
        // SAFETY: plain fcntl clearing FD_CLOEXEC on an fd we own.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } < 0 {
            Err(errno())
        } else {
            Ok(())
        }
    }
}

/// The capacity of the pipe `fd`, in bytes (at least `PIPE_BUF` on fallback).
pub fn pipe_size(fd: i32) -> usize {
    // SAFETY: plain fcntl querying pipe capacity.
    let r = unsafe { libc::fcntl(fd, libc::F_GETPIPE_SZ) };
    if r > 0 { r as usize } else { 4096 }
}

/// Duplicates `fd` to a close-on-exec fd numbered 10 or above.
pub fn dup_high(fd: i32) -> Result<i32, i32> {
    // SAFETY: plain fcntl.
    let r = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) };
    if r < 0 { Err(errno()) } else { Ok(r) }
}

/// A copy of `fd` at the lowest free fd from `min` on, inherited by
/// commands (not close-on-exec).
pub fn dup_from(fd: i32, min: i32) -> Result<i32, i32> {
    // SAFETY: plain fcntl.
    let r = unsafe { libc::fcntl(fd, libc::F_DUPFD, min) };
    if r < 0 { Err(errno()) } else { Ok(r) }
}

/// An anonymous file in memory, close-on-exec.
pub fn memfd() -> Result<i32, i32> {
    // The raw system call, as glibc only has a wrapper from 2.27 on and
    // release builds link against 2.17 (an older kernel gives ENOSYS).
    // SAFETY: a valid name, plain memfd_create.
    let r = unsafe { libc::syscall(libc::SYS_memfd_create, c"luish".as_ptr(), libc::MFD_CLOEXEC) };
    if r < 0 { Err(errno()) } else { Ok(r as i32) }
}

/// Whether `fd` is open and not one of the shell's own: those are
/// close-on-exec (such as the copies that redirections save at 10 and
/// above), while redirections leave the user's fds inherited by commands.
pub fn fd_is_users(fd: i32) -> bool {
    // SAFETY: plain fcntl.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    flags >= 0 && flags & libc::FD_CLOEXEC == 0
}

/// Closes every open file descriptor `>= min_fd`. Async-signal-safe (no heap
/// allocation) so it can be called between `fork` and `execve`.
#[cfg(feature = "plugins")]
pub fn close_fds_from(min_fd: i32) {
    let min_fd = min_fd.max(0);
    // Use raw `SYS_close_range` (Linux 5.9+) so binaries linked against older
    // glibc (2.17) don't require the glibc 2.34 wrapper; fall back on ENOSYS
    // or EPERM (seccomp).
    // SAFETY: plain close_range syscall on our own fd table.
    let r = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            min_fd as libc::c_uint,
            libc::c_uint::MAX,
            0 as libc::c_uint,
        )
    };
    if r == 0 {
        return;
    }
    // SAFETY: plain getrlimit + close loop.
    unsafe {
        let mut lim: libc::rlimit = std::mem::zeroed();
        let max_fd = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) == 0 && lim.rlim_cur != libc::RLIM_INFINITY {
            lim.rlim_cur.min(4096) as i32
        } else {
            1024
        };
        for fd in min_fd..max_fd {
            libc::close(fd);
        }
    }
}

/// A close-on-exec pipe: (read end, write end).
pub fn pipe() -> Result<(i32, i32), i32> {
    let mut fds = [0; 2];
    // SAFETY: valid output array.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        Err(errno())
    } else {
        Ok((fds[0], fds[1]))
    }
}

/// `poll(2)` on `fds`, optionally bounded by `deadline`, retried on EINTR.
/// Returns `Ok(true)` if at least one descriptor is ready, or `Ok(false)` on
/// timeout.
#[cfg(feature = "plugins")]
pub fn poll_until(fds: &mut [libc::pollfd], deadline: Option<std::time::Instant>) -> Result<bool, i32> {
    loop {
        let timeout_ms = match deadline {
            None => -1,
            Some(d) => {
                let rem = d.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    0
                } else {
                    rem.as_millis().clamp(1, i32::MAX as u128) as i32
                }
            }
        };
        // SAFETY: a valid array of `pollfd`s, of the length given.
        let r = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if r > 0 {
            return Ok(true);
        }
        if r == 0 {
            if deadline.is_none_or(|d| std::time::Instant::now() >= d) {
                return Ok(false);
            }
            continue;
        }
        let e = errno();
        if e != libc::EINTR {
            return Err(e);
        }
        if crate::signals::is_pending(libc::SIGINT) {
            return Err(libc::EINTR);
        }
        if let Some(d) = deadline
            && std::time::Instant::now() >= d
        {
            return Ok(false);
        }
    }
}

/// Waits up to `ms` milliseconds (0: not at all) for `fd` to be readable,
/// or at its end. Not retried on EINTR.
pub fn poll_readable(fd: i32, ms: i32) -> Result<bool, i32> {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid `pollfd`.
    match unsafe { libc::poll(&mut p, 1, ms) } {
        n if n < 0 => Err(errno()),
        n => Ok(n > 0 && p.revents & libc::POLLNVAL == 0),
    }
}

pub fn isatty(fd: i32) -> bool {
    // SAFETY: plain isatty.
    unsafe { libc::isatty(fd) == 1 }
}

pub fn fork() -> Result<i32, i32> {
    // SAFETY: the shell is single-threaded.
    let pid = unsafe { libc::fork() };
    if pid < 0 { Err(errno()) } else { Ok(pid) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitStatus {
    Exited(i32),
    Signaled(i32, bool),
    Stopped(i32),
    Continued,
}

impl WaitStatus {
    /// The value of `$?` for this status.
    pub fn code(&self) -> i32 {
        match *self {
            WaitStatus::Exited(c) => c,
            WaitStatus::Signaled(s, _) | WaitStatus::Stopped(s) => 128 + s,
            WaitStatus::Continued => 0,
        }
    }
}

/// `waitpid(2)`. `Ok(None)` means no child changed state (WNOHANG).
pub fn waitpid(pid: i32, flags: i32) -> Result<Option<(i32, WaitStatus)>, i32> {
    let mut status = 0;
    // SAFETY: valid output pointer.
    let r = unsafe { libc::waitpid(pid, &mut status, flags) };
    if r < 0 {
        return Err(errno());
    }
    if r == 0 {
        return Ok(None);
    }
    let ws = if libc::WIFEXITED(status) {
        WaitStatus::Exited(libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        WaitStatus::Signaled(libc::WTERMSIG(status), libc::WCOREDUMP(status))
    } else if libc::WIFSTOPPED(status) {
        WaitStatus::Stopped(libc::WSTOPSIG(status))
    } else {
        WaitStatus::Continued
    };
    Ok(Some((r, ws)))
}

pub fn kill(pid: i32, sig: i32) -> Result<(), i32> {
    // SAFETY: plain kill.
    if unsafe { libc::kill(pid, sig) } < 0 {
        Err(errno())
    } else {
        Ok(())
    }
}

/// Null-terminated pointer arrays for `argv` and `env`. The pointers borrow
/// from the returned `CString`s and from `env`.
fn exec_arrays(
    argv: &[Vec<u8>],
    env: &[CString],
) -> (Vec<CString>, Vec<*const libc::c_char>, Vec<*const libc::c_char>) {
    let argv: Vec<CString> = argv.iter().map(|a| cstr(a)).collect();
    let mut argv_p: Vec<*const libc::c_char> = argv.iter().map(|a| a.as_ptr()).collect();
    argv_p.push(std::ptr::null());
    let mut env_p: Vec<*const libc::c_char> = env.iter().map(|a| a.as_ptr()).collect();
    env_p.push(std::ptr::null());
    (argv, argv_p, env_p)
}

pub fn execve(path: &[u8], argv: &[Vec<u8>], env: &[CString]) -> i32 {
    let path = cstr(path);
    let (_argv, argv_p, env_p) = exec_arrays(argv, env);
    // SAFETY: null-terminated arrays of valid C strings.
    unsafe {
        libc::execve(path.as_ptr(), argv_p.as_ptr(), env_p.as_ptr());
    }
    errno()
}

/// Runs a program in a new process with `posix_spawn`, which glibc
/// implements with `clone(CLONE_VM | CLONE_VFORK)`: unlike `fork`, it doesn't
/// copy the page tables. The child inherits the signal mask, ignored
/// signals and file descriptors. Returns the pid, or the error of `execve`.
pub fn spawn(path: &[u8], argv: &[Vec<u8>], env: &[CString]) -> Result<i32, i32> {
    let path = cstr(path);
    let (_argv, argv_p, env_p) = exec_arrays(argv, env);
    let mut pid = 0;
    // SAFETY: null-terminated arrays of valid C strings; null attributes and
    // file actions mean the defaults.
    let r = unsafe {
        libc::posix_spawn(
            &mut pid,
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            argv_p.as_ptr() as *const *mut libc::c_char,
            env_p.as_ptr() as *const *mut libc::c_char,
        )
    };
    if r == 0 { Ok(pid) } else { Err(r) }
}

fn with_passwd<R>(
    mut call: impl FnMut(&mut libc::passwd, *mut libc::c_char, usize, &mut *mut libc::passwd) -> i32,
    extract: impl FnOnce(&libc::passwd) -> R,
) -> Option<R> {
    let mut buf = vec![0u8; 1024];
    loop {
        // SAFETY: zeroed `passwd` is populated by the `_r` lookup when `*result != null`.
        let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = call(&mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut result);
        if rc == libc::ERANGE && buf.len() < 1024 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        return Some(extract(&pw));
    }
}

fn with_group<R>(
    mut call: impl FnMut(&mut libc::group, *mut libc::c_char, usize, &mut *mut libc::group) -> i32,
    extract: impl FnOnce(&libc::group) -> R,
) -> Option<R> {
    let mut buf = vec![0u8; 1024];
    loop {
        // SAFETY: zeroed `group` is populated by the `_r` lookup when `*result != null`.
        let mut gr: libc::group = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::group = std::ptr::null_mut();
        let rc = call(&mut gr, buf.as_mut_ptr().cast(), buf.len(), &mut result);
        if rc == libc::ERANGE && buf.len() < 1024 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        return Some(extract(&gr));
    }
}

pub fn home_dir(user: &[u8]) -> Option<Vec<u8>> {
    let c = cstr(user);
    with_passwd(
        |pw, buf, len, res| {
            // SAFETY: valid pointers and buffer length for `getpwnam_r`.
            unsafe { libc::getpwnam_r(c.as_ptr(), pw, buf, len, res) }
        },
        |pw| {
            // SAFETY: `pw_dir` points into the caller-owned buffer.
            unsafe { CStr::from_ptr(pw.pw_dir).to_bytes().to_vec() }
        },
    )
}

/// The names of all users (for completion).
pub fn user_names() -> Vec<Vec<u8>> {
    static PWENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PWENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    // SAFETY: `PWENT_LOCK` serializes `setpwent`/`getpwent`/`endpwent` across threads.
    unsafe {
        libc::setpwent();
        loop {
            let pw = libc::getpwent();
            if pw.is_null() {
                break;
            }
            out.push(CStr::from_ptr((*pw).pw_name).to_bytes().to_vec());
        }
        libc::endpwent();
    }
    out
}

/// The user id of a user name.
pub fn user_id(user: &[u8]) -> Option<u32> {
    let c = cstr(user);
    with_passwd(
        |pw, buf, len, res| {
            // SAFETY: valid pointers and buffer length for `getpwnam_r`.
            unsafe { libc::getpwnam_r(c.as_ptr(), pw, buf, len, res) }
        },
        |pw| pw.pw_uid,
    )
}

/// The group id of a group name.
pub fn group_id(group: &[u8]) -> Option<u32> {
    let c = cstr(group);
    with_group(
        |gr, buf, len, res| {
            // SAFETY: valid pointers and buffer length for `getgrnam_r`.
            unsafe { libc::getgrnam_r(c.as_ptr(), gr, buf, len, res) }
        },
        |gr| gr.gr_gid,
    )
}

pub fn own_home_dir() -> Option<Vec<u8>> {
    let uid = getuid();
    with_passwd(
        |pw, buf, len, res| {
            // SAFETY: valid pointers and buffer length for `getpwuid_r`.
            unsafe { libc::getpwuid_r(uid, pw, buf, len, res) }
        },
        |pw| {
            // SAFETY: `pw_dir` points into the caller-owned buffer.
            unsafe { CStr::from_ptr(pw.pw_dir).to_bytes().to_vec() }
        },
    )
}

/// The name of the user with the real user id.
pub fn user_name() -> Option<Vec<u8>> {
    user_name_of(getuid())
}

/// The name of the user with id `uid`.
pub fn user_name_of(uid: u32) -> Option<Vec<u8>> {
    with_passwd(
        |pw, buf, len, res| {
            // SAFETY: valid pointers and buffer length for `getpwuid_r`.
            unsafe { libc::getpwuid_r(uid, pw, buf, len, res) }
        },
        |pw| {
            // SAFETY: `pw_name` points into the caller-owned buffer.
            unsafe { CStr::from_ptr(pw.pw_name).to_bytes().to_vec() }
        },
    )
}

/// The name of the group with id `gid`.
pub fn group_name_of(gid: u32) -> Option<Vec<u8>> {
    with_group(
        |gr, buf, len, res| {
            // SAFETY: valid pointers and buffer length for `getgrgid_r`.
            unsafe { libc::getgrgid_r(gid, gr, buf, len, res) }
        },
        |gr| {
            // SAFETY: `gr_name` points into the caller-owned buffer.
            unsafe { CStr::from_ptr(gr.gr_name).to_bytes().to_vec() }
        },
    )
}

/// `uname(2)`: the system's name, node name, release, version and machine.
pub fn uname() -> Option<[Vec<u8>; 5]> {
    // SAFETY: uname fills the buffer, whose fields it NUL-terminates.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) != 0 {
            return None;
        }
        let f = |field: &[libc::c_char]| CStr::from_ptr(field.as_ptr()).to_bytes().to_vec();
        Some([
            f(&u.sysname),
            f(&u.nodename),
            f(&u.release),
            f(&u.version),
            f(&u.machine),
        ])
    }
}

/// The host name (empty if it can't be found).
pub fn hostname() -> Vec<u8> {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname into a buffer of the given size.
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if r != 0 {
        return Vec::new();
    }
    buf.iter().take_while(|&&c| c != 0).copied().collect()
}

/// The name of the terminal open on `fd`.
pub fn ttyname(fd: i32) -> Option<Vec<u8>> {
    let mut buf = [0u8; 256];
    // SAFETY: ttyname_r into a buffer of the given size.
    let r = unsafe { libc::ttyname_r(fd, buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    (r == 0).then(|| buf.iter().take_while(|&&c| c != 0).copied().collect())
}

/// The current local time.
pub fn localtime() -> libc::tm {
    // SAFETY: time with a null pointer only returns the time, and
    // localtime_r fills the `tm` it is given.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

/// Formats a time with `strftime`.
pub fn strftime(fmt: &[u8], tm: &libc::tm) -> Vec<u8> {
    if fmt.is_empty() {
        return Vec::new();
    }
    let c = cstr(fmt);
    let mut buf = vec![0u8; 256];
    loop {
        // SAFETY: strftime writes at most `buf.len()` bytes into `buf`.
        let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), c.as_ptr(), tm) };
        // 0 means the result didn't fit, or is empty.
        if n > 0 || buf.len() >= 4096 {
            buf.truncate(n);
            return buf;
        }
        buf.resize(buf.len() * 2, 0);
    }
}

pub fn chdir(path: &[u8]) -> Result<(), i32> {
    let c = cstr(path);
    // SAFETY: valid path.
    if unsafe { libc::chdir(c.as_ptr()) } < 0 {
        Err(errno())
    } else {
        Ok(())
    }
}

#[cfg(feature = "plugins")]
pub fn fchdir(fd: i32) -> Result<(), i32> {
    // SAFETY: plain fchdir.
    if unsafe { libc::fchdir(fd) } < 0 {
        Err(errno())
    } else {
        Ok(())
    }
}

pub fn umask(mask: u32) -> u32 {
    // SAFETY: plain umask.
    unsafe { libc::umask(mask as libc::mode_t) as u32 }
}

pub fn lseek(fd: i32, off: i64, whence: i32) -> Result<i64, i32> {
    // SAFETY: plain lseek.
    let r = unsafe { libc::lseek(fd, off, whence) };
    if r < 0 { Err(errno()) } else { Ok(r) }
}

/// Lists a directory, including `.` and `..`. `None` if it can't be read.
pub fn read_dir(path: &[u8]) -> Option<Vec<Vec<u8>>> {
    let c = cstr(if path.is_empty() { b"." } else { path });
    // SAFETY: opendir/readdir/closedir on a valid path.
    unsafe {
        let d = libc::opendir(c.as_ptr());
        if d.is_null() {
            return None;
        }
        let mut out = Vec::new();
        loop {
            let e = libc::readdir(d);
            if e.is_null() {
                break;
            }
            let name = CStr::from_ptr((*e).d_name.as_ptr()).to_bytes();
            out.push(name.to_vec());
        }
        libc::closedir(d);
        Some(out)
    }
}

/// The entries of a directory with their `d_type` (`DT_UNKNOWN` if the
/// file system doesn't give it), including `.` and `..`.
pub fn read_dir_typed(path: &[u8]) -> Option<Vec<(Vec<u8>, u8)>> {
    let c = cstr(if path.is_empty() { b"." } else { path });
    // SAFETY: opendir/readdir/closedir on a valid path.
    unsafe {
        let d = libc::opendir(c.as_ptr());
        if d.is_null() {
            return None;
        }
        let mut out = Vec::new();
        loop {
            let e = libc::readdir(d);
            if e.is_null() {
                break;
            }
            let name = CStr::from_ptr((*e).d_name.as_ptr()).to_bytes();
            out.push((name.to_vec(), (*e).d_type));
        }
        libc::closedir(d);
        Some(out)
    }
}

pub fn getpid() -> i32 {
    // SAFETY: always succeeds.
    unsafe { libc::getpid() }
}

pub fn getpgrp() -> i32 {
    // SAFETY: always succeeds.
    unsafe { libc::getpgrp() }
}

pub fn setpgid(pid: i32, pgid: i32) -> Result<(), i32> {
    // SAFETY: plain setpgid.
    if unsafe { libc::setpgid(pid, pgid) } < 0 {
        Err(errno())
    } else {
        Ok(())
    }
}

pub fn tcgetpgrp(fd: i32) -> Result<i32, i32> {
    // SAFETY: plain tcgetpgrp.
    let r = unsafe { libc::tcgetpgrp(fd) };
    if r < 0 { Err(errno()) } else { Ok(r) }
}

/// `tcsetpgrp(3)`, with all signals blocked so that it can't be interrupted
/// (as dash does).
pub fn tcsetpgrp(fd: i32, pgid: i32) -> Result<(), i32> {
    // SAFETY: blocking and restoring the signal mask around a tcsetpgrp.
    unsafe {
        let mut all: libc::sigset_t = std::mem::zeroed();
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut all);
        libc::sigprocmask(libc::SIG_SETMASK, &all, &mut old);
        let r = libc::tcsetpgrp(fd, pgid);
        let e = errno();
        libc::sigprocmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        if r < 0 { Err(e) } else { Ok(()) }
    }
}

pub fn tcgetattr(fd: i32) -> Option<libc::termios> {
    // SAFETY: valid output buffer.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        (libc::tcgetattr(fd, &mut t) == 0).then_some(t)
    }
}

/// The size of the terminal on `fd`, as columns and rows (either may be 0
/// if it isn't known).
pub fn window_size(fd: i32) -> Option<(usize, usize)> {
    // SAFETY: TIOCGWINSZ fills a winsize.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        (libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0).then_some((ws.ws_col.into(), ws.ws_row.into()))
    }
}

pub fn tcsetattr(fd: i32, t: &libc::termios) {
    // SAFETY: valid termios.
    unsafe {
        libc::tcsetattr(fd, libc::TCSADRAIN, t);
    }
}

pub fn raise(sig: i32) {
    // SAFETY: plain raise.
    unsafe {
        libc::raise(sig);
    }
}

/// Blocks all signals and returns the previous mask.
pub fn block_signals() -> libc::sigset_t {
    // SAFETY: plain sigprocmask with valid sets.
    unsafe {
        let mut all: libc::sigset_t = std::mem::zeroed();
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut all);
        libc::sigprocmask(libc::SIG_SETMASK, &all, &mut old);
        old
    }
}

pub fn set_signal_mask(mask: &libc::sigset_t) {
    // SAFETY: plain sigprocmask with a valid set.
    unsafe {
        libc::sigprocmask(libc::SIG_SETMASK, mask, std::ptr::null_mut());
    }
}

/// Sets a file's access and modification times to now.
pub fn touch(path: &[u8]) -> Result<(), i32> {
    let c = cstr(path);
    // SAFETY: valid path; null times mean now.
    if unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), std::ptr::null(), 0) } < 0 {
        Err(errno())
    } else {
        Ok(())
    }
}

/// Formats `t` (seconds since the epoch) as local time with `strftime_l`, in
/// the locale `locale` for `LC_TIME` without mutating process-global locale
/// state (the shell otherwise stays in the C locale).
pub fn format_time(t: i64, fmt: &[u8], locale: &[u8]) -> Vec<u8> {
    if fmt.is_empty() {
        return Vec::new();
    }
    let loc = cstr(locale);
    let fmt_c = cstr(fmt);
    // SAFETY: `localtime_r` fills the `tm` it is given; `newlocale` / `freelocale`
    // create and release a thread-safe locale handle passed to `strftime_l`.
    unsafe {
        let t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        let l = libc::newlocale(libc::LC_TIME_MASK, loc.as_ptr(), std::ptr::null_mut());
        if l.is_null() {
            return strftime(fmt, &tm);
        }
        let mut buf = vec![0u8; 256];
        loop {
            let n = libc::strftime_l(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), fmt_c.as_ptr(), &tm, l);
            if n > 0 || buf.len() >= 4096 {
                buf.truncate(n);
                libc::freelocale(l);
                return buf;
            }
            buf.resize(buf.len() * 2, 0);
        }
    }
}

#[cfg(all(test, feature = "plugins"))]
mod tests {
    use super::*;

    #[test]
    fn close_fds_from_closes_extra_fds() {
        let (r, w) = pipe().unwrap();
        let pid = fork().unwrap();
        if pid == 0 {
            close_fds_from(3);
            // SAFETY: checking fd validity in forked child before _exit.
            let r_open = unsafe { libc::fcntl(r, libc::F_GETFD) } >= 0;
            let w_open = unsafe { libc::fcntl(w, libc::F_GETFD) } >= 0;
            let code = if !r_open && !w_open { 0 } else { 1 };
            unsafe { libc::_exit(code) };
        }
        close(r);
        close(w);
        let ws = loop {
            match waitpid(pid, 0) {
                Ok(Some((_, ws))) => break ws,
                Err(libc::EINTR) => continue,
                other => panic!("unexpected waitpid: {other:?}"),
            }
        };
        assert_eq!(ws, WaitStatus::Exited(0));
    }
}
