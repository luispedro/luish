//! The server of the SSH mode (`luish --serve`): a relay process between
//! the client (on stdin and stdout) and the shell, which runs on a pty of
//! its own as a session leader, so that commands, job control and the
//! terminal's signals work as in a local terminal.
//!
//! The relay passes what the client types to the pty while a command runs,
//! and what the pty prints to the client. The shell's messages (requests
//! for a line, answers to Tab) come on a socket. A request for a line is
//! sent only once everything the pty printed before it has been: the shell
//! writes `SYNC` to the pty before asking, and the relay takes it out.
//!
//! Keys typed while the request is on its way are not lost: asked to hold
//! (`msg::HOLD`), the relay stops writing keys to the pty until the line
//! comes back, and the shell reads those left on the pty to send them with
//! the request. The request says where in the client's input the relay
//! stopped, so that the client starts the line with the keys after it.
//!
//! With `LUISH_CHAOS` set, the link to the client is a bad network
//! (`chaos.rs`), for testing.

use std::collections::VecDeque;
use std::time::Instant;

use super::chaos::Chaos;
use super::{Dec, Enc, Forward, Frame, MAGIC, Reader, VERSION, msg, write_frame};
use crate::sys;

/// Generates a per-session `SYNC` marker with a 128-bit random nonce so
/// arbitrary program output cannot spoof it and desync the relay.
fn make_sync_marker() -> Vec<u8> {
    let mut bytes = [0u8; 16];
    let ok = sys::open(b"/dev/urandom", libc::O_RDONLY, 0).ok().is_some_and(|fd| {
        let mut got = 0;
        while got < bytes.len() {
            match sys::read(fd, &mut bytes[got..], false) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        sys::close(fd);
        got == bytes.len()
    });
    if !ok {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let a = t.as_nanos() as u64 ^ (sys::getpid() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let b = (t.as_nanos() >> 64) as u64 ^ 0xbf58_476d_1ce4_e5b9;
        bytes[..8].copy_from_slice(&a.to_le_bytes());
        bytes[8..].copy_from_slice(&b.to_le_bytes());
    }
    let mut out = b"\x1b]6973;luish-sync-".to_vec();
    for b in bytes {
        out.extend_from_slice(format!("{b:02x}").as_bytes());
    }
    out.push(0x07);
    out
}

fn fail(what: &str) -> ! {
    let msg = format!("luish --serve: {what}\n");
    sys::write_all(2, msg.as_bytes());
    sys::exit(1)
}

/// Starts the server: greets the client, opens the pty and forks the shell
/// onto it. Returns in the shell, with its end of the socket to the relay,
/// after taking the client's variables for its terminal and locale
/// (`forward`); the relay never returns.
pub fn start() -> (i32, Vec<u8>) {
    let chaos = Chaos::from_env().unwrap_or_else(|()| fail("LUISH_CHAOS must be 0, 1 or 2, or LEVEL:SEED"));
    let mut hello = Enc::default();
    hello.u32(VERSION).str(env!("CARGO_PKG_VERSION"));
    if !sys::write_all(1, MAGIC) || !write_frame(1, msg::HELLO, &hello.buf) {
        sys::exit(1);
    }
    let mut from_client = Reader::default();
    let Some(f) = from_client.read(0) else { sys::exit(1) };
    let mut d = Dec::new(&f.data);
    if f.kind != msg::HELLO || d.u32() != Some(VERSION) {
        // The client reports it, having our version.
        sys::exit(1);
    }
    let (Some(cols), Some(rows), Some(vars)) = (d.u32(), d.u32(), d.list(|d| Some((d.bytes()?, d.bytes()?)))) else {
        fail("the client sent no greeting");
    };
    for (name, value) in vars {
        let Some(how) = super::forward(&name) else { continue };
        let (name, value) = (sys::cstr(&name), sys::cstr(&value));
        // SAFETY: single-threaded, before anything reads the environment.
        unsafe { libc::setenv(name.as_ptr(), value.as_ptr(), (how == Forward::Replace).into()) };
    }
    let ws = libc::winsize {
        ws_row: rows as u16,
        ws_col: cols as u16,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master, mut slave) = (0, 0);
    // SAFETY: valid out-pointers and winsize.
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &ws) } < 0 {
        fail(&format!("cannot open a pty: {}", sys::strerror(sys::errno())));
    }
    let mut sv = [0; 2];
    // SAFETY: valid output array.
    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
            0,
            sv.as_mut_ptr(),
        )
    } < 0
    {
        fail(&format!("socketpair: {}", sys::strerror(sys::errno())));
    }
    let sync = make_sync_marker();
    let pid = sys::fork().unwrap_or_else(|e| fail(&format!("fork: {}", sys::strerror(e))));
    if pid == 0 {
        sys::close(master);
        sys::close(sv[0]);
        // SAFETY: plain calls on our own fds; the pty becomes the
        // controlling terminal of the new session.
        unsafe {
            libc::setsid();
            libc::ioctl(slave, libc::TIOCSCTTY, 0);
        }
        for fd in 0..3 {
            let _ = sys::dup2(slave, fd);
        }
        if slave > 2 {
            sys::close(slave);
        }
        return (sv[1], sync);
    }
    sys::close(slave);
    sys::close(sv[1]);
    // Ignore SIGPIPE in the relay (not the child shell) so a closed control
    // socket or transport pipe is handled cleanly rather than killing it.
    // SAFETY: plain signal disposition.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    // The pty's output is read as it comes, and the shell's messages as
    // they come, so neither blocks the relay.
    // SAFETY: fcntl on our own fd.
    unsafe {
        libc::fcntl(
            master,
            libc::F_SETFL,
            libc::fcntl(master, libc::F_GETFL) | libc::O_NONBLOCK,
        )
    };
    Relay {
        master,
        ctl: sv[0],
        ctl_open: true,
        pid,
        sync,
        from_client,
        from_shell: Reader::default(),
        held: VecDeque::new(),
        syncs: 0,
        kept: Vec::new(),
        to_pty: Vec::new(),
        received: 0,
        held_at: None,
        chaos: chaos.map(Box::new),
    }
    .run()
}

struct Relay {
    master: i32,
    /// The socket to the shell.
    ctl: i32,
    /// False once the shell closes `ctl` (exited or `exec`d another program).
    ctl_open: bool,
    pid: i32,
    /// Per-session `SYNC` marker shared with the forked shell.
    sync: Vec<u8>,
    from_client: Reader,
    from_shell: Reader,
    /// Requests for a line waiting for their `SYNC`.
    held: VecDeque<Frame>,
    /// `SYNC`s seen that no request has waited for yet.
    syncs: usize,
    /// The end of the pty's output, kept back while it may be the start of
    /// a `SYNC`.
    kept: Vec<u8>,
    /// Keys for the pty that it hasn't taken yet.
    to_pty: Vec<u8>,
    /// The bytes of input the client has sent.
    received: u64,
    /// While the shell waits for a line: how many of them went to the pty.
    held_at: Option<u64>,
    /// The bad network between the client and the relay, if testing.
    chaos: Option<Box<Chaos>>,
}

impl Relay {
    fn run(mut self) -> ! {
        let mut pty_open = true;
        loop {
            self.arrive();
            while let Some(f) = self
                .from_client
                .next()
                .unwrap_or_else(|()| fail("bad message from the client"))
            {
                self.client_frame(f);
            }
            let mut fds = [
                libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: if self.ctl_open { self.ctl } else { -1 },
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: if pty_open { self.master } else { -1 },
                    events: libc::POLLIN | if self.to_pty.is_empty() { 0 } else { libc::POLLOUT },
                    revents: 0,
                },
            ];
            // What may be the start of a `SYNC` waits only briefly; without
            // the socket, the process is checked for now and then.
            let timeout = match (self.kept.is_empty(), self.ctl_open) {
                (false, _) => 50,
                (true, false) => 100,
                (true, true) => -1,
            };
            // Or until the next bytes arrive through the chaos.
            let (timeout, chaos) = match self.chaos.as_ref().and_then(|c| c.wait(Instant::now())) {
                Some(w) if timeout < 0 || w < timeout => (w, true),
                _ => (timeout, false),
            };
            let ready = super::poll(&mut fds, timeout);
            if !self.ctl_open
                && let Ok(Some((_, ws))) = sys::waitpid(self.pid, libc::WNOHANG)
            {
                self.finish(ws.code());
            }
            if !ready {
                if !chaos {
                    self.flush();
                }
                continue;
            }
            if fds[2].revents & libc::POLLOUT != 0 {
                self.write_pty();
            }
            if fds[2].revents & !libc::POLLOUT != 0 && !self.read_pty() {
                pty_open = false;
            }
            if fds[1].revents != 0 {
                match self.from_shell.fill(self.ctl) {
                    Some(true) => loop {
                        match self.from_shell.next() {
                            Ok(Some(f)) => self.shell_frame(f),
                            Ok(None) => break,
                            Err(()) => {
                                self.ctl_open = false;
                                break;
                            }
                        }
                    },
                    _ => self.ctl_open = false,
                }
            }
            if fds[0].revents != 0 && !self.read_client() {
                // The client has gone: closing the pty hangs up the shell.
                sys::close(self.master);
                sys::exit(0);
            }
        }
    }

    fn client_frame(&mut self, f: Frame) {
        match f.kind {
            msg::INPUT => {
                self.received += f.data.len() as u64;
                if self.held_at.is_none() {
                    self.to_pty.extend_from_slice(&f.data);
                    self.write_pty();
                }
            }
            msg::RESIZE => {
                let mut d = Dec::new(&f.data);
                if let (Some(c), Some(r)) = (d.u32(), d.u32()) {
                    super::set_window_size(self.master, c as u16, r as u16);
                }
            }
            kind => {
                if kind == msg::LINE {
                    self.held_at = None;
                }
                if self.ctl_open && !super::write_socket_frame(self.ctl, f.kind, &f.data) {
                    self.ctl_open = false;
                }
            }
        }
    }

    fn shell_frame(&mut self, f: Frame) {
        match f.kind {
            msg::HOLD => {
                self.held_at = Some(self.received - self.to_pty.len() as u64);
                self.to_pty.clear();
                if !super::write_socket_frame(self.ctl, msg::HELD, &[]) {
                    self.ctl_open = false;
                }
            }
            msg::REQUEST => {
                self.held.push_back(f);
                self.release();
            }
            _ => self.send_client(f.kind, &f.data),
        }
    }

    fn send_client(&mut self, kind: u8, data: &[u8]) {
        match &mut self.chaos {
            Some(c) => c.send(&super::frame(kind, data), Instant::now()),
            None if !write_frame(1, kind, data) => {
                sys::close(self.master);
                sys::exit(0);
            }
            None => {}
        }
    }

    /// Reads what the client sent. False once it has gone.
    fn read_client(&mut self) -> bool {
        let Some(c) = &mut self.chaos else {
            return self.from_client.fill(0) == Some(true);
        };
        let mut buf = [0u8; 16384];
        match sys::read(0, &mut buf, false) {
            Ok(n @ 1..) => {
                c.receive(&buf[..n], Instant::now());
                true
            }
            _ => false,
        }
    }

    /// Passes on, each way, the bytes the chaos has let through by now.
    /// Exits once it has dropped the connection.
    fn arrive(&mut self) {
        let Some(c) = &mut self.chaos else { return };
        let a = c.arrived(Instant::now());
        self.from_client.feed(&a.inp);
        if a.gone || !sys::write_all(1, &a.out) {
            sys::close(self.master);
            sys::exit(0);
        }
    }

    /// Sends the requests whose `SYNC` has come.
    fn release(&mut self) {
        while self.syncs > 0 {
            let Some(f) = self.held.pop_front() else { break };
            self.syncs -= 1;
            let mut e = Enc::default();
            e.u64(self.held_at.unwrap_or(self.received));
            e.buf.extend_from_slice(&f.data);
            self.send_client(f.kind, &e.buf);
        }
    }

    /// Writes as many of the keys typed as the pty takes now.
    fn write_pty(&mut self) {
        while !self.to_pty.is_empty() {
            // SAFETY: a valid buffer of the length given.
            let n = unsafe { libc::write(self.master, self.to_pty.as_ptr().cast(), self.to_pty.len()) };
            match n {
                1.. => drop(self.to_pty.drain(..n as usize)),
                _ if sys::errno() == libc::EINTR => {}
                _ if sys::errno() == libc::EAGAIN => return,
                // The pty has gone: the keys with it.
                _ => self.to_pty.clear(),
            }
        }
    }

    /// Passes on what the pty printed. False once the pty is closed (no
    /// process has it open any more).
    fn read_pty(&mut self) -> bool {
        let mut buf = [0u8; 16384];
        match sys::read(self.master, &mut buf, false) {
            Ok(0) => false,
            Ok(n) => {
                self.output(&buf[..n]);
                true
            }
            Err(libc::EAGAIN) => true,
            Err(_) => false,
        }
    }

    /// Passes on the pty's output, without the `SYNC`s, then the requests
    /// they let through.
    fn output(&mut self, data: &[u8]) {
        self.kept.extend_from_slice(data);
        let mut out = Vec::with_capacity(self.kept.len());
        let mut rest = &self.kept[..];
        let sync = &self.sync;
        while let Some(i) = rest.windows(sync.len()).position(|w| w == sync.as_slice()) {
            out.extend_from_slice(&rest[..i]);
            rest = &rest[i + sync.len()..];
            self.syncs += 1;
        }
        // The longest end that may be the start of a `SYNC` is kept back.
        let keep = (1..sync.len().min(rest.len() + 1))
            .rev()
            .find(|&n| sync.starts_with(&rest[rest.len() - n..]))
            .unwrap_or(0);
        out.extend_from_slice(&rest[..rest.len() - keep]);
        self.kept = rest[rest.len() - keep..].to_vec();
        if !out.is_empty() {
            self.send_client(msg::OUTPUT, &out);
        }
        self.release();
    }

    /// Sends what was kept back, when nothing more has come.
    fn flush(&mut self) {
        let kept = std::mem::take(&mut self.kept);
        if !kept.is_empty() {
            self.send_client(msg::OUTPUT, &kept);
        }
    }

    /// The shell has exited, with `status`: sends the rest of the output,
    /// until no process has the pty open or nothing more comes for a while,
    /// then the status.
    fn finish(&mut self, status: i32) -> ! {
        loop {
            let mut fds = [libc::pollfd {
                fd: self.master,
                events: libc::POLLIN,
                revents: 0,
            }];
            if !super::poll(&mut fds, 200) || !self.read_pty() {
                break;
            }
        }
        self.flush();
        let mut e = Enc::default();
        e.u32(status as u32);
        self.send_client(msg::EXIT, &e.buf);
        while let Some(c) = &self.chaos
            && c.sending()
        {
            let w = c.wait(Instant::now()).unwrap_or(0);
            super::poll(&mut [], w);
            self.arrive();
        }
        sys::exit(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_marker_is_random_osc() {
        let a = make_sync_marker();
        let b = make_sync_marker();
        assert!(a.starts_with(b"\x1b]6973;luish-sync-"));
        assert!(a.ends_with(b"\x07"));
        assert_eq!(a.len(), b"\x1b]6973;luish-sync-".len() + 32 + 1);
        assert_ne!(a, b);
    }
}
