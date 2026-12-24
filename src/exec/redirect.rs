//! Redirections, with save/restore for commands run in the shell process.

use crate::ast::*;
use crate::options::Opt;
use crate::shell::{Flow, Shell};
use crate::sys;

/// Fds replaced by redirections: (fd, saved copy or `None` if it was closed).
#[must_use]
#[derive(Default)]
pub struct SavedFds(Vec<(i32, Option<i32>)>);

impl SavedFds {
    /// Where `fd` pointed before the redirections: its saved copy if it was
    /// replaced (`None` if it was closed then), otherwise `fd` itself.
    pub fn original(&self, fd: i32) -> Option<i32> {
        match self.0.iter().find(|(f, _)| *f == fd) {
            Some((_, copy)) => *copy,
            None => Some(fd),
        }
    }
}

/// Why redirections failed.
pub enum RedirError {
    /// A file couldn't be opened, or an fd duplicated: the command fails
    /// with this status (and, for a special built-in, the shell exits).
    Open(i32),
    /// An expansion error, which is fatal like any other.
    Flow(Flow),
}

impl From<Flow> for RedirError {
    fn from(f: Flow) -> Self {
        RedirError::Flow(f)
    }
}

impl From<RedirError> for Flow {
    fn from(e: RedirError) -> Self {
        match e {
            RedirError::Open(n) => Flow::Error(n),
            RedirError::Flow(f) => f,
        }
    }
}

enum Action {
    /// Move this newly opened fd into place.
    Owned(i32),
    /// Duplicate an existing fd.
    Dup(i32),
    Close,
}

pub fn open_error(e: i32) -> String {
    match e {
        libc::ENOENT | libc::ENOTDIR => "No such file".into(),
        _ => sys::strerror(e),
    }
}

pub fn create_error(e: i32) -> String {
    match e {
        libc::ENOENT | libc::ENOTDIR => "Directory nonexistent".into(),
        _ => sys::strerror(e),
    }
}

/// The file of `$(<file)` (or `$(0<file)`): a `$(...)` that is only one
/// redirection of standard input.
pub fn file_subst(list: &List) -> Option<&Word> {
    let [cc] = &list[..] else { return None };
    let pipeline = &cc.list.first;
    if cc.async_ || !cc.list.rest.is_empty() || pipeline.negated {
        return None;
    }
    let [Command::Simple(sc)] = &pipeline.cmds[..] else {
        return None;
    };
    let [r] = &sc.redirs[..] else { return None };
    match &r.target {
        RedirTarget::Word(w) if r.kind == RedirKind::In && r.fd.unwrap_or(0) == 0 && r.var.is_none() => {
            (sc.words.is_empty() && sc.assigns.is_empty()).then_some(w)
        }
        _ => None,
    }
}

pub(super) fn clear_cloexec(fd: i32) {
    // SAFETY: plain fcntl.
    unsafe {
        libc::fcntl(fd, libc::F_SETFD, 0);
    }
}

impl Shell {
    /// Applies redirections left to right. With `save`, the replaced fds are
    /// saved so that [`Shell::restore_redirs`] can undo them. On failure,
    /// everything done so far is undone.
    pub fn redirect(&mut self, redirs: &[Redirect], save: bool) -> Result<SavedFds, RedirError> {
        let mut saved = SavedFds::default();
        for r in redirs {
            if let Err(e) = self.apply_redirect(r, save, &mut saved) {
                self.restore_redirs(saved);
                return Err(e);
            }
        }
        Ok(saved)
    }

    pub fn restore_redirs(&mut self, saved: SavedFds) {
        for (fd, copy) in saved.0.into_iter().rev() {
            match copy {
                Some(c) => {
                    let _ = sys::dup2(c, fd);
                    sys::close(c);
                }
                None => sys::close(fd),
            }
        }
    }

    /// The file of a redirection. With `setopt expand.braces`, its braces
    /// are expanded, and more than one word is an error, as in bash.
    fn redirect_target(&mut self, w: &Word) -> Result<Vec<u8>, RedirError> {
        if self.opt(Opt::BraceExpand)
            && crate::expand::brace::has_brace(w)
            && let Some(words) = crate::expand::brace::expand(w, &mut |w| self.expand_word_str(w))?
        {
            if let [w] = words.as_slice() {
                return Ok(self.expand_word_str(w)?);
            }
            self.error(format!("{}: ambiguous redirect", crate::cmdtext::word(w)));
            return Err(RedirError::Open(1));
        }
        Ok(self.expand_word_str(w)?)
    }

    /// The value of `$(<file)`: the file's contents, read by the shell
    /// itself, as in ksh, bash and zsh (dash only opens it, so the value is
    /// empty). As in bash and zsh, the name is expanded in the shell, not
    /// in a subshell (`${x:=f}` assigns, and an expansion error is fatal).
    /// A file that can't be opened or read (a directory) gives status 1, as
    /// in zsh.
    #[inline(never)]
    pub fn file_subst(&mut self, w: &Word) -> Result<Vec<u8>, Flow> {
        let mut out = Vec::new();
        let status = match self.redirect_target(w) {
            Ok(name) => self.read_file(&name, &mut out)?,
            Err(RedirError::Open(n)) => n,
            Err(RedirError::Flow(f)) => return Err(f),
        };
        self.subst_status = Some(status);
        out.retain(|&b| b != 0);
        while out.last() == Some(&b'\n') {
            out.pop();
        }
        Ok(out)
    }

    /// Appends the contents of the file `name` to `out`, running traps for
    /// signals that arrive meanwhile. Returns the status.
    fn read_file(&mut self, name: &[u8], out: &mut Vec<u8>) -> Result<i32, Flow> {
        let shown = String::from_utf8_lossy(name);
        let fd = match sys::open(name, libc::O_RDONLY, 0) {
            Ok(fd) => fd,
            Err(e) => {
                self.error(format!("cannot open {shown}: {}", open_error(e)));
                return Ok(1);
            }
        };
        if let Some(st) = sys::fstat(fd)
            && st.st_mode & libc::S_IFMT == libc::S_IFREG
        {
            let _ = out.try_reserve((st.st_size.max(0) as usize).min(16 << 20));
        }
        let mut buf = [0u8; 8192];
        let r = loop {
            // Also before the first read: the signal may have come already.
            if let Err(f) = self.run_pending_traps() {
                break Err(f);
            }
            match sys::read(fd, &mut buf, true) {
                Ok(0) => break Ok(0),
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(libc::EINTR) => {}
                Err(e) => {
                    self.error(format!("cannot read {shown}: {}", sys::strerror(e)));
                    break Ok(1);
                }
            }
        };
        sys::close(fd);
        r
    }

    /// Moves the job-control terminal fd out of the way if a user redirection
    /// targets it directly (e.g. `exec 10>&-` or `10>/tmp/x`).
    fn protect_internal_fd(&mut self, fd: i32) {
        if let Some(t) = &mut self.jobctl
            && t.fd == fd
            && let Ok(moved) = sys::dup_high(t.fd)
        {
            sys::close(t.fd);
            t.fd = moved;
        }
    }

    fn apply_redirect(&mut self, r: &Redirect, save: bool, saved: &mut SavedFds) -> Result<(), RedirError> {
        if let Some(name) = &r.var {
            return self.apply_var_redirect(r, name);
        }
        let Ok(fd) = i32::try_from(r.fd.unwrap_or(r.kind.default_fd())) else {
            self.error("Bad file descriptor");
            return Err(RedirError::Open(2));
        };
        self.protect_internal_fd(fd);
        let action = self.redirect_source(r, fd)?;
        if save && !saved.0.iter().any(|(f, _)| *f == fd) {
            // If opening the target returned `fd` itself, `fd` was closed
            // beforehand; saving it now would duplicate the new file and leak
            // it open on restore.
            let was_closed = matches!(action, Action::Owned(new) if new == fd);
            let copy = if was_closed || !sys::fd_is_users(fd) {
                None
            } else {
                sys::dup_high(fd).ok()
            };
            saved.0.push((fd, copy));
        }
        match action {
            Action::Owned(new) => {
                if new != fd {
                    let r = sys::dup2(new, fd);
                    sys::close(new);
                    if let Err(e) = r {
                        self.error(format!("{fd}: {}", sys::strerror(e)));
                        return Err(RedirError::Open(2));
                    }
                } else {
                    clear_cloexec(fd);
                }
            }
            Action::Dup(src) => {
                if src != fd
                    && let Err(e) = sys::dup2(src, fd)
                {
                    self.error(format!("{fd}: {}", sys::strerror(e)));
                    return Err(RedirError::Open(2));
                }
            }
            Action::Close => {
                if sys::fd_is_users(fd) {
                    sys::close(fd);
                }
            }
        }
        Ok(())
    }

    /// What a redirection to (or from) `fd` points it to.
    fn redirect_source(&mut self, r: &Redirect, fd: i32) -> Result<Action, RedirError> {
        Ok(match &r.target {
            RedirTarget::HereDoc(body) => {
                let body = body.borrow().clone();
                let text = if body.quoted {
                    body.body.as_literal().unwrap_or_default().to_vec()
                } else {
                    self.expand_word_str(&body.body)?
                };
                Action::Owned(self.heredoc_fd(&text)?)
            }
            RedirTarget::Word(w) if r.kind == RedirKind::HereString => {
                let mut text = self.expand_here_string(w)?;
                text.push(b'\n');
                Action::Owned(self.heredoc_fd(&text)?)
            }
            RedirTarget::Word(w) => {
                let target = self.redirect_target(w)?;
                self.redirect_action(r.kind, &target, fd)?
            }
        })
    }

    /// `{name}>file` (`setopt syntax.fd_vars`), as in bash and zsh: opens a
    /// new fd, 10 or above, and sets `name` to its number, or with `>&-`
    /// closes the fd in `name`. Either way the change outlasts the command
    /// (it isn't saved and restored), also for commands other than `exec`.
    /// Errors give status 1, as in both.
    #[inline(never)]
    fn apply_var_redirect(&mut self, r: &Redirect, name: &[u8]) -> Result<(), RedirError> {
        let shown = String::from_utf8_lossy(name).into_owned();
        // An fd that isn't open is a valid target here (`3>&3` is not).
        match self.redirect_source(r, -1)? {
            Action::Close => {
                let value = self.get_var(name).unwrap_or_default();
                let fd = std::str::from_utf8(&value).ok().and_then(|s| s.parse::<i32>().ok());
                let Some(fd) = fd.filter(|_| value.iter().all(u8::is_ascii_digit)) else {
                    self.error(format!("parameter {shown} does not contain a file descriptor"));
                    return Err(RedirError::Open(1));
                };
                if sys::fd_is_users(fd) {
                    sys::close(fd);
                }
                Ok(())
            }
            action => {
                let (Action::Owned(src) | Action::Dup(src)) = action else {
                    unreachable!()
                };
                let new = sys::dup_from(src, 10);
                if let Action::Owned(src) = action {
                    sys::close(src);
                }
                let new = new.map_err(|e| {
                    self.error(format!("{shown}: {}", sys::strerror(e)));
                    RedirError::Open(1)
                })?;
                if let Err(msg) = self.try_set_var(name, new.to_string().into_bytes()) {
                    sys::close(new);
                    self.error(msg);
                    return Err(RedirError::Open(1));
                }
                Ok(())
            }
        }
    }

    fn redirect_action(&mut self, kind: RedirKind, target: &[u8], fd: i32) -> Result<Action, RedirError> {
        let name = String::from_utf8_lossy(target).into_owned();
        let open = |sh: &Shell, flags: i32, create: bool| {
            sys::open(target, flags, 0o666).map(Action::Owned).map_err(|e| {
                if create {
                    sh.error(format!("cannot create {name}: {}", create_error(e)));
                } else {
                    sh.error(format!("cannot open {name}: {}", open_error(e)));
                }
                RedirError::Open(2)
            })
        };
        use libc::{O_APPEND, O_CREAT, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY};
        match kind {
            RedirKind::In => open(self, O_RDONLY, false),
            RedirKind::Out if self.opt(Opt::Noclobber) => match sys::open(target, O_WRONLY | O_CREAT | O_EXCL, 0o666) {
                Ok(fd) => Ok(Action::Owned(fd)),
                Err(libc::EEXIST) => match sys::open(target, O_WRONLY, 0o666) {
                    Ok(fd) => {
                        let regular = sys::fstat(fd).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFREG);
                        if regular {
                            sys::close(fd);
                            self.error(format!("cannot create {name}: File exists"));
                            return Err(RedirError::Open(2));
                        }
                        Ok(Action::Owned(fd))
                    }
                    Err(e) => {
                        self.error(format!("cannot create {name}: {}", create_error(e)));
                        Err(RedirError::Open(2))
                    }
                },
                Err(e) => {
                    self.error(format!("cannot create {name}: {}", create_error(e)));
                    Err(RedirError::Open(2))
                }
            },
            RedirKind::Out | RedirKind::Clobber => open(self, O_WRONLY | O_CREAT | O_TRUNC, true),
            RedirKind::Append => open(self, O_WRONLY | O_CREAT | O_APPEND, true),
            RedirKind::ReadWrite => open(self, O_RDWR | O_CREAT, true),
            RedirKind::DupIn | RedirKind::DupOut => {
                if target == b"-" {
                    return Ok(Action::Close);
                }
                let n = std::str::from_utf8(target).ok().and_then(|s| s.parse::<i32>().ok());
                match n {
                    Some(n) if target.iter().all(|c| c.is_ascii_digit()) => {
                        // As in dash, `3>&3` does nothing, even if 3 is closed.
                        // The shell's own fds count as closed, so that after
                        // `exec 10>&-`, `>&10` can't reach a saved copy at 10.
                        if n != fd && !sys::fd_is_users(n) {
                            self.error(format!("{n}: Bad file descriptor"));
                            return Err(RedirError::Open(2));
                        }
                        Ok(Action::Dup(n))
                    }
                    _ => {
                        // A syntax error in dash, so fatal.
                        self.error("Syntax error: Bad fd number");
                        Err(RedirError::Flow(Flow::Error(2)))
                    }
                }
            }
            RedirKind::HereDoc | RedirKind::HereString => unreachable!(),
        }
    }

    /// Creates a temporary file in `$TMPDIR` (or `/tmp`) whose name starts
    /// with `name`. Returns the fd (close-on-exec) and the path.
    pub fn temp_file(&self, name: &[u8]) -> Result<(i32, Vec<u8>), Flow> {
        let mut prefix = self
            .get_var(b"TMPDIR")
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| b"/tmp".to_vec());
        prefix.push(b'/');
        prefix.extend_from_slice(name);
        sys::mkstemp(&prefix).map_err(|e| {
            self.error(format!("cannot create temp file: {}", sys::strerror(e)));
            Flow::Error(2)
        })
    }

    /// An fd from which the here-doc text can be read.
    fn heredoc_fd(&mut self, text: &[u8]) -> Result<i32, Flow> {
        if text.len() <= 65536
            && let Ok((r, w)) = sys::pipe()
        {
            if text.len() <= sys::pipe_size(w) {
                let ok = sys::write_all(w, text);
                sys::close(w);
                if ok {
                    return Ok(r);
                }
                sys::close(r);
            } else {
                sys::close(r);
                sys::close(w);
            }
        }
        // Too big for a pipe buffer: use an unlinked temporary file.
        let (fd, path) = self.temp_file(b"luish-heredoc-")?;
        sys::unlink(&path);
        if !sys::write_all(fd, text) {
            sys::close(fd);
            self.error("cannot write temp file");
            return Err(Flow::Error(2));
        }
        let _ = sys::lseek(fd, 0, libc::SEEK_SET);
        Ok(fd)
    }
}
