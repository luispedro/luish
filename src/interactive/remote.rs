//! The line editor's side of the SSH mode (`crate::remote`). On the server,
//! `serve_line` sends the client what the editor needs to read a line (a
//! [`Request`]) and answers its questions (Tab, and files for the
//! highlighter) until the line comes back. On the client, `client_line`
//! reads the line as the request asks, with the editor's questions sent
//! back to the server through a [`Link`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rustyline::{Cmd, KeyCode, KeyEvent, Modifiers};

use super::complete::{Names, ShellHelper, Tab};
use super::highlight::{Colors, Found, Query, VarKind};
use super::history::{Changes, Sent};
use super::keys::Edit;
use super::menu::{Item, Kind, Matches};
use super::{EDITOR, EXIT, EditorGuard, Request, ShellGuard};
use crate::hash::HashMap;
use crate::input::Line;
use crate::lexer::AliasMap;
use crate::remote::escape::{self, Action};
use crate::remote::{Dec, Enc, LineReply, Reader, msg};
use crate::shell::Shell;
use crate::style::{Color, Style};
use crate::sys;

/// How long the highlighter waits for the server to answer about a file
/// before it draws the line without the answer.
const LOOKUP_WAIT: Duration = Duration::from_millis(20);

/// How long Tab waits for the server to answer before giving up so a stalled
/// SSH link cannot freeze the local editor indefinitely.
const TAB_WAIT: Duration = Duration::from_secs(5);

/// The highlighter's questions about files, with their answers (None
/// until they come).
type Lookups = HashMap<(Query, Vec<u8>), Option<Found>>;

thread_local! {
    /// On the server: the shell's end of the socket to the relay.
    static SERVE: Cell<i32> = const { Cell::new(-1) };
    /// Per-session `SYNC` marker shared with the relay.
    static SYNC: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static FROM_RELAY: RefCell<Reader> = RefCell::default();
    /// What the client has been sent of the history.
    static SENT: RefCell<Sent> = RefCell::default();
    /// The generation of the commands on `PATH` that the client has.
    static COMMANDS_SENT: Cell<u64> = const { Cell::new(0) };

    /// On the client: the connection to the server.
    static LINK: RefCell<Option<Box<dyn Link>>> = const { RefCell::new(None) };
    /// The commands on the server's `PATH`.
    static COMMANDS: RefCell<Rc<Vec<Vec<u8>>>> = RefCell::default();
    /// The highlighter's questions since the prompt.
    static LOOKUPS: RefCell<Lookups> = RefCell::default();
    /// Counts the requests, so that answers about the files for an earlier
    /// one are dropped.
    static PROMPT: Cell<u64> = const { Cell::new(0) };
    /// Counts `msg::TAB` requests so late `TAB_REPLY` frames from a timed-out
    /// Tab are ignored even if still in flight when the next Tab is sent.
    static TAB_SEQ: Cell<u64> = const { Cell::new(0) };
    /// Counts `msg::WIDGET` requests for matching `WIDGET_REPLY` frames.
    static WIDGET_SEQ: Cell<u64> = const { Cell::new(0) };
    /// Keys typed while the last command ran that the next lines start
    /// with.
    static AHEAD: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The escape character (`remote::escape`), on the client only; whether
    /// it was typed on an empty line (as the last key); and the escape that
    /// ended the line.
    static ESCAPE: Cell<Option<u8>> = const { Cell::new(None) };
    static ESCAPE_HELD: Cell<bool> = const { Cell::new(false) };
    static ESCAPED: Cell<Option<Action>> = const { Cell::new(None) };
}

/// Whether this shell is the server of the SSH mode.
pub fn serving() -> bool {
    SERVE.get() >= 0
}

/// Makes this shell the server, talking to the relay over `fd` with `sync`.
pub fn start_serving(fd: i32, sync: Vec<u8>) {
    SERVE.set(fd);
    SYNC.set(sync);
}

/// Reads a line through the client, as `req` asks, answering its questions
/// meanwhile. The shell exits if the relay has gone.
pub fn serve_line(sh: &mut Shell, req: Request) -> Line {
    let fd = SERVE.get();
    let history = super::with_history(|h| SENT.with_borrow_mut(|s| h.changes(s)));
    // The completer runs here, with the names of this prompt.
    let commands = EDITOR.with_borrow_mut(|e| {
        let h = e.as_mut()?.helper_mut()?;
        h.names = req.names.clone();
        h.value = req.value;
        let (generation, names) = h.path_commands(COMMANDS_SENT.get());
        COMMANDS_SENT.set(generation);
        names
    });
    // Once the relay holds the keys that come, those on the pty are all
    // there is to take.
    if !crate::remote::write_socket_frame(fd, msg::HOLD, &[]) {
        sh.exit(128 + libc::SIGHUP);
    }
    loop {
        match FROM_RELAY.with_borrow_mut(|r| r.read(fd)) {
            Some(f) if f.kind == msg::HELD => break,
            Some(_) => {}
            None => sh.exit(128 + libc::SIGHUP),
        }
    }
    let mut e = Enc::default();
    encode_request(&mut e, &req, history.as_ref(), commands.as_deref(), &typeahead());
    SYNC.with_borrow(|sync| sys::write_all(1, sync));
    if !crate::remote::write_socket_frame(fd, msg::REQUEST, &e.buf) {
        sh.exit(128 + libc::SIGHUP);
    }
    let line = {
        let _ed = EditorGuard::enter();
        let _guard = ShellGuard::set(sh as *mut Shell);
        loop {
            let Some(f) = FROM_RELAY.with_borrow_mut(|r| r.read(fd)) else {
                break None;
            };
            match f.kind {
                msg::LINE => match LineReply::decode(&f.data) {
                    Some(LineReply::Text(t)) => break Some(Line::Text(t)),
                    Some(LineReply::Interrupted) => break Some(Line::Interrupted),
                    _ => break Some(Line::Eof),
                },
                msg::TAB => {
                    let mut d = Dec::new(&f.data);
                    let (Some(seq), Some(before), Some(after)) = (d.u64(), d.bytes(), d.bytes()) else {
                        continue;
                    };
                    let tab = EDITOR.with_borrow(|e| Some(e.as_ref()?.helper()?.tab(&before, &after)));
                    let mut e = Enc::default();
                    e.u64(seq);
                    encode_tab(&mut e, &tab.unwrap_or(Tab::Matches(before.len(), Matches::default())));
                    crate::remote::write_socket_frame(fd, msg::TAB_REPLY, &e.buf);
                }
                msg::LOOKUP => {
                    let mut d = Dec::new(&f.data);
                    let (Some(prompt), Some(q), Some(path)) = (d.u64(), d.u8().and_then(query), d.bytes()) else {
                        continue;
                    };
                    let mut e = Enc::default();
                    e.u64(prompt).u8(q as u8).bytes(&path);
                    encode_found(&mut e, &super::highlight::look_up(q, &path));
                    crate::remote::write_socket_frame(fd, msg::LOOKUP_REPLY, &e.buf);
                }
                msg::WIDGET => {
                    let mut d = Dec::new(&f.data);
                    let (Some(seq), Some(name), Some(line), Some(pos)) = (d.u64(), d.string(), d.string(), d.usize())
                    else {
                        continue;
                    };
                    let edit = if pos <= line.len() && line.is_char_boundary(pos) {
                        super::run_widget(&name, &line, pos)
                    } else {
                        None
                    };
                    let mut e = Enc::default();
                    e.u64(seq);
                    encode_widget_reply(&mut e, edit.as_ref());
                    crate::remote::write_socket_frame(fd, msg::WIDGET_REPLY, &e.buf);
                    if EXIT.get().is_some() {
                        break None;
                    }
                }
                _ => {}
            }
        }
    };
    if let Some(n) = EXIT.take() {
        sh.exit(n);
    }
    line.unwrap_or_else(|| sh.exit(128 + libc::SIGHUP))
}

/// The keys typed on the pty that no command read, which the client starts
/// the next line with.
fn typeahead() -> Vec<u8> {
    let Some(saved) = sys::tcgetattr(0) else {
        return Vec::new();
    };
    let mut t = saved;
    t.c_lflag &= !(libc::ICANON | libc::ECHO);
    t.c_cc[libc::VMIN] = 0;
    t.c_cc[libc::VTIME] = 0;
    sys::tcsetattr(0, &t);
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n @ 1..) = sys::read(0, &mut buf, false) {
        out.extend_from_slice(&buf[..n]);
    }
    sys::tcsetattr(0, &saved);
    out
}

/// Result of waiting for a reply frame on a [`Link`].
pub enum Reply {
    Frame(u8, Vec<u8>),
    Timeout,
    Disconnected,
}

/// The client's connection to the server (see `remote/client.rs`).
pub trait Link {
    /// Sends a message to the shell. False if the connection has gone.
    fn send(&self, kind: u8, data: &[u8]) -> bool;
    /// The next message from the shell, waiting at most `wait` (or until
    /// one comes, if None).
    fn reply(&self, wait: Option<Duration>) -> Reply;
    /// Buffers an unrelated frame or disconnect event (`None`) so the main
    /// client loop receives it once editing returns.
    fn stash(&self, event: Option<(u8, Vec<u8>)>);
}

/// Sets up the client's line editor, which asks `link` what Tab does and
/// about files, with `escape` as the escape character. Returns false if
/// the editor can't be used.
pub fn init_client(link: Box<dyn Link>, escape: Option<u8>) -> bool {
    LINK.set(Some(link));
    ESCAPE.set(escape);
    let mut helper = ShellHelper::default();
    helper.remote_tab = Some(remote_tab);
    helper.run_widget = Some(remote_widget);
    helper.lookup = Some(lookup);
    super::install_editor(helper)
}

/// Reads a line as the request in `data` asks, after the relay's count.
/// `unsent` gives the keys sent to the server from that count on, which
/// the pty didn't get, and `held` whether the escape character was typed
/// after them. `escape` does what an escape typed in the line asks. None
/// if the request can't be read (from a server that speaks another
/// protocol).
pub fn client_line(
    data: &[u8],
    unsent: impl FnOnce(u64) -> Vec<u8>,
    held: bool,
    mut escape: impl FnMut(Action),
) -> Option<LineReply> {
    let mut d = Dec::new(data);
    let held_at = d.u64()?;
    let mut req = decode_request(&mut d)?;
    let changes = decode_changes(&mut d)?;
    let commands = match d.opt_bytes()? {
        Some(b) => Some(decode_list(&b)?),
        None => None,
    };
    ESCAPE_HELD.set(false);
    // Those the pty got first, then the others.
    let mut typed = d.bytes()?;
    typed.extend(unsent(held_at));
    if held && let Some(c) = ESCAPE.get() {
        typed.push(c);
        ESCAPE_HELD.set(true);
    }
    super::with_history(|h| h.apply(changes));
    if let Some(c) = commands {
        COMMANDS.set(Rc::new(c));
    }
    req.names.commands = Some(COMMANDS.with_borrow(Rc::clone));
    PROMPT.set(PROMPT.get() + 1);
    LOOKUPS.with_borrow_mut(HashMap::clear);
    // Keys typed ahead: a whole line runs as it is, without editing; the
    // rest starts the line.
    let ahead = AHEAD.with_borrow_mut(|a| {
        a.extend(typed_text(&typed));
        match a.iter().position(|&c| c == b'\n') {
            Some(i) => Err(a.drain(..=i).collect::<Vec<u8>>()),
            None => Ok(std::mem::take(a)),
        }
    });
    match ahead {
        Err(line) => {
            ESCAPE_HELD.set(false);
            sys::write_all(1, req.prompt.as_bytes());
            sys::write_all(1, &line);
            return Some(LineReply::Text(line));
        }
        Ok(text) if !text.is_empty() => {
            let mut start = req.start.take().unwrap_or_default();
            start.push_str(&String::from_utf8_lossy(&text));
            req.start = Some(start);
        }
        Ok(_) => {}
    }
    loop {
        let reply = match super::edit(req.clone()) {
            // Where the editor reads whole lines, the escape is a line.
            Line::Text(t) if let Some(a) = escape_line(&t) => {
                escape(a);
                continue;
            }
            Line::Text(t) => LineReply::Text(t),
            Line::Interrupted => match ESCAPED.take() {
                // The line was empty: it starts again.
                Some(a) => {
                    escape(a);
                    req.start = None;
                    continue;
                }
                None => LineReply::Interrupted,
            },
            Line::Eof => LineReply::Eof,
        };
        return Some(reply);
    }
}

/// The keys typed ahead that can start a line: text, Tab and newlines.
/// Other control characters are dropped, and so are escape sequences
/// whole (an arrow key's `ESC [ A`, `ESC O A`, or Alt and a key), so that
/// what follows ESC doesn't end up in the line.
fn typed_text(keys: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(keys.len());
    let mut i = 0;
    while i < keys.len() {
        let c = keys[i];
        i += 1;
        match c {
            0x1b => match keys.get(i) {
                // CSI: parameters, up to a final byte.
                Some(b'[') => {
                    i += 1;
                    while keys.get(i).is_some_and(|c| !(0x40..=0x7e).contains(c)) {
                        i += 1;
                    }
                    i += 1;
                }
                // SS3 and a key.
                Some(b'O') => i += 2,
                Some(_) => i += 1,
                None => {}
            },
            b'\t' | b'\n' => out.push(c),
            _ if c >= b' ' && c != 0x7f => out.push(c),
            _ => {}
        }
    }
    out
}

/// The escape that the line `t` makes, on a terminal that the editor
/// doesn't support (as `TERM=dumb`), which reads whole lines.
fn escape_line(t: &[u8]) -> Option<Action> {
    match t {
        [c, key, b'\n'] if Some(*c) == ESCAPE.get() && !super::EDITS.get() => escape::action(*key),
        _ => None,
    }
}

/// In the client's line editor, before `key` does anything: the escapes,
/// as ssh's but at the start of an empty line. The escape character goes
/// into the line as any other; a key after it that makes an escape ends
/// the line, which `client_line` then reads again, and writes the rest of
/// the escape (as ssh does).
pub fn escape_key(key: KeyEvent, line: &str, pos: usize) -> Option<Cmd> {
    let ch = ESCAPE.get()?;
    let held = ESCAPE_HELD.replace(false);
    let byte = match key {
        KeyEvent(KeyCode::Char(c), Modifiers::NONE) if c.is_ascii() => c as u8,
        KeyEvent(KeyCode::Char(c @ '@'..='_'), Modifiers::CTRL) => c as u8 - b'@',
        _ => return None,
    };
    if line.is_empty() && byte == ch {
        ESCAPE_HELD.set(true);
        return None;
    }
    // Not in vi's command mode, where the character doesn't go in.
    if !held || line.as_bytes() != [ch] || pos != 1 {
        return None;
    }
    if byte == ch {
        return Some(Cmd::Noop);
    }
    let a = escape::action(byte)?;
    // Over the autosuggestion.
    sys::write_all(1, b"\x1b[K");
    sys::write_all(1, escape::echo(a));
    ESCAPED.set(Some(a));
    Some(Cmd::Interrupt)
}

/// Tab, in the client: the server works out what it does.
fn remote_tab(before: &[u8], after: &[u8]) -> Tab {
    let none = || Tab::Matches(before.len(), Matches::default());
    LINK.with_borrow(|link| {
        let Some(link) = link else { return none() };
        // Drain any stale `TAB_REPLY` / `WIDGET_REPLY` from a previously timed-out
        // request (and any queued lookup replies) before sending the new request.
        loop {
            match link.reply(Some(Duration::ZERO)) {
                Reply::Frame(msg::TAB_REPLY | msg::WIDGET_REPLY, _) => {}
                Reply::Frame(msg::LOOKUP_REPLY, data) => store_lookup(&data),
                Reply::Frame(kind, data) => {
                    let exit = kind == msg::EXIT;
                    link.stash(Some((kind, data)));
                    if exit {
                        return none();
                    }
                    break;
                }
                Reply::Disconnected => {
                    link.stash(None);
                    return none();
                }
                Reply::Timeout => break,
            }
        }
        let seq = TAB_SEQ.get().wrapping_add(1);
        TAB_SEQ.set(seq);
        let mut e = Enc::default();
        e.u64(seq).bytes(before).bytes(after);
        if !link.send(msg::TAB, &e.buf) {
            return none();
        }
        let until = Instant::now() + TAB_WAIT;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return none();
            }
            match link.reply(Some(left)) {
                Reply::Frame(msg::TAB_REPLY, data) => {
                    let mut d = Dec::new(&data);
                    if d.u64() != Some(seq) {
                        continue;
                    }
                    let tab = decode_tab(&mut d).filter(|t| {
                        let start = match t {
                            Tab::Expand(s, _) | Tab::Matches(s, _) => *s,
                        };
                        start <= before.len() && std::str::from_utf8(before).is_ok_and(|s| s.is_char_boundary(start))
                    });
                    return tab.unwrap_or_else(none);
                }
                Reply::Frame(msg::LOOKUP_REPLY, data) => store_lookup(&data),
                Reply::Frame(msg::WIDGET_REPLY, _) => {}
                Reply::Frame(kind, data) => {
                    let exit = kind == msg::EXIT;
                    link.stash(Some((kind, data)));
                    if exit {
                        return none();
                    }
                }
                Reply::Disconnected => {
                    link.stash(None);
                    return none();
                }
                Reply::Timeout => return none(),
            }
        }
    })
}

/// Custom line-editor widget, in the client: the server runs the extension
/// widget and returns the edit to apply.
fn remote_widget(name: &str, line: &str, pos: usize) -> Option<Edit> {
    LINK.with_borrow(|link| {
        let link = link.as_ref()?;
        loop {
            match link.reply(Some(Duration::ZERO)) {
                Reply::Frame(msg::TAB_REPLY | msg::WIDGET_REPLY, _) => {}
                Reply::Frame(msg::LOOKUP_REPLY, data) => store_lookup(&data),
                Reply::Frame(kind, data) => {
                    let exit = kind == msg::EXIT;
                    link.stash(Some((kind, data)));
                    if exit {
                        return None;
                    }
                    break;
                }
                Reply::Disconnected => {
                    link.stash(None);
                    return None;
                }
                Reply::Timeout => break,
            }
        }
        let seq = WIDGET_SEQ.get().wrapping_add(1);
        WIDGET_SEQ.set(seq);
        let mut e = Enc::default();
        e.u64(seq).str(name).str(line).usize(pos);
        if !link.send(msg::WIDGET, &e.buf) {
            return None;
        }
        let until = Instant::now() + TAB_WAIT;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match link.reply(Some(left)) {
                Reply::Frame(msg::WIDGET_REPLY, data) => {
                    let mut d = Dec::new(&data);
                    if d.u64() != Some(seq) {
                        continue;
                    }
                    return decode_widget_reply(&mut d)?.filter(|ed| valid_edit(line, ed));
                }
                Reply::Frame(msg::LOOKUP_REPLY, data) => store_lookup(&data),
                Reply::Frame(msg::TAB_REPLY, _) => {}
                Reply::Frame(kind, data) => {
                    let exit = kind == msg::EXIT;
                    link.stash(Some((kind, data)));
                    if exit {
                        return None;
                    }
                }
                Reply::Disconnected => {
                    link.stash(None);
                    return None;
                }
                Reply::Timeout => return None,
            }
        }
    })
}

/// Checks that `edit` has valid UTF-8 boundaries and offsets for `line`.
fn valid_edit(line: &str, edit: &Edit) -> bool {
    let (start, end) = (edit.range.start, edit.range.end);
    if start > end || end > line.len() || !line.is_char_boundary(start) || !line.is_char_boundary(end) {
        return false;
    }
    let Some(new_len) = (line.len() - (end - start)).checked_add(edit.text.len()) else {
        return false;
    };
    if edit.pos > new_len {
        return false;
    }
    if edit.pos <= start {
        line.is_char_boundary(edit.pos)
    } else if edit.pos <= start + edit.text.len() {
        edit.text.is_char_boundary(edit.pos - start)
    } else {
        line.is_char_boundary(end + (edit.pos - start - edit.text.len()))
    }
}

/// A question about a file, in the client: the server answers, if it does
/// so soon enough; a later answer is used at a later redraw.
fn lookup(q: Query, path: &[u8]) -> Option<Found> {
    LINK.with_borrow(|link| {
        let link = link.as_ref()?;
        // The answers that came since.
        loop {
            match link.reply(Some(Duration::ZERO)) {
                Reply::Frame(msg::LOOKUP_REPLY, data) => store_lookup(&data),
                Reply::Frame(msg::TAB_REPLY | msg::WIDGET_REPLY, _) => {}
                Reply::Frame(kind, data) => {
                    link.stash(Some((kind, data)));
                    break;
                }
                Reply::Disconnected => {
                    link.stash(None);
                    return None;
                }
                Reply::Timeout => break,
            }
        }
        let key = (q, path.to_vec());
        if let Some(found) = LOOKUPS.with_borrow(|l| l.get(&key).cloned()) {
            return found;
        }
        let mut e = Enc::default();
        e.u64(PROMPT.get()).u8(q as u8).bytes(path);
        if !link.send(msg::LOOKUP, &e.buf) {
            return None;
        }
        LOOKUPS.with_borrow_mut(|l| l.insert(key.clone(), None));
        let until = Instant::now() + LOOKUP_WAIT;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match link.reply(Some(left)) {
                Reply::Frame(msg::LOOKUP_REPLY, data) => {
                    store_lookup(&data);
                    if let Some(Some(found)) = LOOKUPS.with_borrow(|l| l.get(&key).cloned()) {
                        return Some(found);
                    }
                }
                Reply::Frame(msg::TAB_REPLY | msg::WIDGET_REPLY, _) => {}
                Reply::Frame(kind, data) => {
                    link.stash(Some((kind, data)));
                    return None;
                }
                Reply::Disconnected => {
                    link.stash(None);
                    return None;
                }
                Reply::Timeout => return None,
            }
        }
    })
}

/// Keeps the server's answer about a file, unless it was for an earlier
/// prompt.
fn store_lookup(data: &[u8]) {
    let mut d = Dec::new(data);
    let (Some(prompt), Some(q), Some(path), Some(found)) =
        (d.u64(), d.u8().and_then(query), d.bytes(), decode_found(&mut d))
    else {
        return;
    };
    if prompt == PROMPT.get() {
        LOOKUPS.with_borrow_mut(|l| l.insert((q, path), Some(found)));
    }
}

fn query(n: u8) -> Option<Query> {
    [Query::Executable, Query::Dir, Query::Exists, Query::List]
        .get(n as usize)
        .copied()
}

fn encode_widget_reply(e: &mut Enc, edit: Option<&Edit>) {
    match edit {
        None => {
            e.u8(0);
        }
        Some(edit) => {
            e.u8(1)
                .usize(edit.range.start)
                .usize(edit.range.end)
                .str(&edit.text)
                .usize(edit.pos);
        }
    }
}

fn decode_widget_reply(d: &mut Dec) -> Option<Option<Edit>> {
    match d.u8()? {
        0 => Some(None),
        1 => {
            let start = d.usize()?;
            let end = d.usize()?;
            let text = d.string()?;
            let pos = d.usize()?;
            Some(Some(Edit {
                range: start..end,
                text,
                pos,
            }))
        }
        _ => None,
    }
}

fn encode_found(e: &mut Enc, f: &Found) {
    match f {
        Found::Bool(b) => e.u8(0).bool(*b),
        Found::Names(None) => e.u8(1),
        Found::Names(Some(names)) => e.u8(2).list(names, |e, n| {
            e.bytes(n);
        }),
    };
}

fn decode_found(d: &mut Dec) -> Option<Found> {
    Some(match d.u8()? {
        0 => Found::Bool(d.bool()?),
        1 => Found::Names(None),
        _ => Found::Names(Some(d.list(Dec::bytes)?)),
    })
}

fn encode_tab(e: &mut Enc, tab: &Tab) {
    match tab {
        Tab::Expand(start, text) => {
            e.u8(0).usize(*start).str(text);
        }
        Tab::Matches(start, m) => {
            e.u8(1).usize(*start).list(&m.groups, |e, g| {
                e.str(g);
            });
            e.list(&m.items, |e, i| {
                e.str(&i.display).opt_str(i.desc.as_deref()).str(&i.replacement);
                e.u8(i.kind as u8).usize(i.group as usize);
            });
        }
    }
}

fn decode_tab(d: &mut Dec) -> Option<Tab> {
    Some(match d.u8()? {
        0 => Tab::Expand(d.usize()?, d.string()?),
        _ => {
            let start = d.usize()?;
            let groups = d.list(Dec::string)?;
            let items = d.list(|d| {
                Some(Item {
                    display: d.string()?,
                    desc: d.opt_string()?,
                    replacement: d.string()?,
                    kind: match d.u8()? {
                        0 => Kind::Plain,
                        1 => Kind::Dir,
                        _ => Kind::Exec,
                    },
                    group: u16::try_from(d.usize()?).ok()?,
                })
            })?;
            Tab::Matches(start, Matches { items, groups })
        }
    })
}

fn encode_list(items: &[Vec<u8>]) -> Vec<u8> {
    let mut e = Enc::default();
    e.list(items, |e, i| {
        e.bytes(i);
    });
    e.buf
}

fn decode_list(data: &[u8]) -> Option<Vec<Vec<u8>>> {
    Dec::new(data).list(Dec::bytes)
}

/// The request, then the changes to the history, the commands on `PATH`
/// if they changed, and the keys typed ahead.
fn encode_request(e: &mut Enc, req: &Request, history: Option<&Changes>, commands: Option<&[Vec<u8>]>, typed: &[u8]) {
    e.bool(req.continuation)
        .bytes(&req.pending)
        .str(&req.prompt)
        .opt_str(req.plain.as_deref());
    match &req.right {
        Some(p) => e.u8(1).bytes(&p.text).opt_bytes(p.plain.as_deref()),
        None => e.u8(0),
    };
    e.usize(req.indent)
        .bool(req.transient)
        .bool(req.vi)
        .bool(req.suggest)
        .bool(req.marks)
        .bool(req.highlight_on)
        .opt_str(req.hint.as_deref());
    encode_names(e, &req.names);
    let roles: Vec<_> = req.colors.roles().collect();
    e.list(&roles, |e, (name, style)| {
        e.str(name);
        encode_style(e, style);
    });
    e.opt_str(req.wordchars.as_deref());
    let (version, changes) = req.keymap.to_wire();
    e.u64(version).list(&changes, |e, (seq, w)| {
        e.str(seq).opt_str(*w);
    });
    e.opt_str(req.start.as_deref())
        .bool(req.value)
        .bool(req.history)
        .bool(req.eof);
    match history {
        Some(h) => e.usize(h.first).bool(h.reset).list(&h.added, |e, t| {
            e.str(t);
        }),
        None => e.usize(1).bool(false).u32(0),
    };
    e.opt_bytes(commands.map(encode_list).as_deref()).bytes(typed);
}

fn decode_request(d: &mut Dec) -> Option<Request> {
    let continuation = d.bool()?;
    let pending = d.bytes()?;
    let prompt = d.string()?;
    let plain = d.opt_string()?;
    let right = match d.u8()? {
        0 => None,
        _ => Some(crate::prompt::Prompt {
            text: d.bytes()?,
            plain: d.opt_bytes()?,
        }),
    };
    let indent = d.usize()?;
    let (transient, vi, suggest, marks, highlight_on) = (d.bool()?, d.bool()?, d.bool()?, d.bool()?, d.bool()?);
    let hint = d.opt_string()?;
    let names = decode_names(d)?;
    let roles: HashMap<String, Style> = d.list(|d| Some((d.string()?, decode_style(d)?)))?.into_iter().collect();
    let colors = Rc::new(Colors::new(|n| roles.get(n).cloned().unwrap_or_default()));
    let wordchars = d.opt_string()?;
    let version = d.u64()?;
    let changes = d.list(|d| Some((d.string()?, d.opt_string()?)))?;
    let keymap = super::keys::Keymap::from_wire(version, changes);
    let start = d.opt_string()?;
    let (value, history, eof) = (d.bool()?, d.bool()?, d.bool()?);
    Some(Request {
        continuation,
        pending,
        prompt,
        plain,
        right,
        indent,
        transient,
        vi,
        suggest,
        hint,
        marks,
        names,
        colors,
        highlight_on,
        wordchars,
        keymap,
        start,
        value,
        history,
        eof,
    })
}

fn decode_changes(d: &mut Dec) -> Option<Changes> {
    Some(Changes {
        first: d.usize()?,
        reset: d.bool()?,
        added: d.list(Dec::string)?,
    })
}

/// What the highlighter uses of the names; completion runs on the server.
fn encode_names(e: &mut Enc, n: &Names) {
    e.list(&n.functions, |e, f| {
        e.bytes(f);
    });
    e.list(&n.aliases.sorted(), |e, (name, a)| {
        e.bytes(name).bytes(&a.value).bool(a.global);
    });
    e.list(&n.aliases.sorted_suffixes(), |e, (suffix, value)| {
        e.bytes(suffix).bytes(value);
    });
    let mut vars: Vec<_> = n.vars.iter().collect();
    vars.sort_unstable_by_key(|v| v.0);
    e.list(&vars, |e, (name, kind)| {
        let k = [VarKind::Plain, VarKind::Readonly, VarKind::Array, VarKind::Exported]
            .iter()
            .position(|k| k == *kind)
            .unwrap_or(0);
        e.bytes(name).u8(k as u8);
    });
    e.bytes(&n.path).opt_bytes(n.home.as_deref()).bytes(&n.cdpath);
    e.list(&n.builtins, |e, b| {
        e.bytes(b);
    });
    e.bool(n.autocd)
        .bool(n.braces)
        .bool(n.glob)
        .bool(n.bareglobqual)
        .bool(n.repeat)
        .bool(n.fd_vars)
        .bool(n.paths)
        .bool(n.history_expand);
}

fn decode_names(d: &mut Dec) -> Option<Names> {
    let functions = d.list(Dec::bytes)?;
    let mut aliases = AliasMap::default();
    for (name, value, global) in d.list(|d| Some((d.bytes()?, d.bytes()?, d.bool()?)))? {
        aliases.insert(name, value, global);
    }
    for (suffix, value) in d.list(|d| Some((d.bytes()?, d.bytes()?)))? {
        aliases.insert_suffix(suffix, value);
    }
    let kinds = [VarKind::Plain, VarKind::Readonly, VarKind::Array, VarKind::Exported];
    let vars = d.list(|d| Some((d.bytes()?, *kinds.get(d.u8()? as usize)?)))?;
    Some(Names {
        functions,
        aliases: Rc::new(aliases),
        vars: vars.into_iter().collect(),
        path: d.bytes()?,
        home: d.opt_bytes()?,
        cdpath: d.bytes()?,
        builtins: d.list(Dec::bytes)?,
        autocd: d.bool()?,
        braces: d.bool()?,
        glob: d.bool()?,
        bareglobqual: d.bool()?,
        repeat: d.bool()?,
        fd_vars: d.bool()?,
        paths: d.bool()?,
        history_expand: d.bool()?,
        ..Names::default()
    })
}

fn encode_color(e: &mut Enc, c: Option<Color>) {
    match c {
        None => e.u8(0),
        Some(Color::Default) => e.u8(1),
        Some(Color::Index(i)) => e.u8(2).u8(i),
        Some(Color::Rgb(r, g, b)) => e.u8(3).u8(r).u8(g).u8(b),
    };
}

fn decode_color(d: &mut Dec) -> Option<Option<Color>> {
    Some(match d.u8()? {
        0 => None,
        1 => Some(Color::Default),
        2 => Some(Color::Index(d.u8()?)),
        _ => Some(Color::Rgb(d.u8()?, d.u8()?, d.u8()?)),
    })
}

fn encode_style(e: &mut Enc, s: &Style) {
    encode_color(e, s.fg);
    encode_color(e, s.bg);
    e.u8(s.on).u8(s.off);
    match s.under {
        Some(u) => e.u8(1).u8(u),
        None => e.u8(0),
    };
    encode_color(e, s.ul);
    e.bool(s.plain).opt_str(s.raw.as_deref());
}

fn decode_style(d: &mut Dec) -> Option<Style> {
    let fg = decode_color(d)?;
    let bg = decode_color(d)?;
    let (on, off) = (d.u8()?, d.u8()?);
    let under = match d.u8()? {
        0 => None,
        _ => Some(d.u8()?),
    };
    Some(Style {
        fg,
        bg,
        on,
        off,
        under,
        ul: decode_color(d)?,
        plain: d.bool()?,
        raw: d.opt_string()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip() {
        let mut aliases = AliasMap::default();
        aliases.insert(b"ll".to_vec(), b"ls -l".to_vec(), false);
        aliases.insert_suffix(b"txt".to_vec(), b"less".to_vec());
        let names = Names {
            functions: vec![b"f".to_vec()],
            aliases: Rc::new(aliases),
            vars: [(b"PATH".to_vec(), VarKind::Exported)].into_iter().collect(),
            home: Some(b"/home/u".to_vec()),
            autocd: true,
            ..Names::default()
        };
        let styles = crate::style::Styles::default();
        let r = styles.resolver(Some("default-dark"));
        let req = Request {
            continuation: false,
            pending: b"if x\n".to_vec(),
            prompt: "$ ".into(),
            plain: None,
            right: Some(crate::prompt::Prompt::plain(b"[r]".to_vec())),
            indent: 1,
            transient: true,
            vi: false,
            suggest: true,
            hint: Some("disown -r".into()),
            marks: false,
            names,
            colors: Rc::new(Colors::new(|n| r.get(n))),
            highlight_on: true,
            wordchars: Some("*?".into()),
            keymap: Default::default(),
            start: Some("echo".into()),
            value: true,
            history: false,
            eof: true,
        };
        let changes = Changes {
            first: 3,
            reset: true,
            added: vec!["ls".into()],
        };
        let mut e = Enc::default();
        encode_request(&mut e, &req, Some(&changes), Some(&[b"ls".to_vec()]), b"x");
        let mut d = Dec::new(&e.buf);
        let got = decode_request(&mut d).unwrap();
        assert_eq!(got.pending, req.pending);
        assert_eq!(got.right.unwrap().text, b"[r]");
        assert!(got.transient && got.suggest && !got.vi);
        assert_eq!(got.hint.as_deref(), Some("disown -r"));
        assert_eq!(got.names.aliases.get(b"ll").unwrap().value, b"ls -l");
        assert_eq!(got.names.aliases.sorted_suffixes().len(), 1);
        assert_eq!(got.names.vars.get(&b"PATH"[..]), Some(&VarKind::Exported));
        assert_eq!(got.names.home.as_deref(), Some(&b"/home/u"[..]));
        assert!(got.names.autocd);
        let role = super::super::highlight::role::UNKNOWN;
        assert_eq!(got.colors.sgr(role), req.colors.sgr(role));
        assert_eq!(got.start.as_deref(), Some("echo"));
        assert!(got.value && !got.history && got.eof);
        let c = decode_changes(&mut d).unwrap();
        assert_eq!((c.first, c.reset, c.added), (3, true, vec!["ls".to_string()]));
        assert_eq!(decode_list(&d.opt_bytes().unwrap().unwrap()).unwrap(), [b"ls".to_vec()]);
        assert_eq!(d.bytes().unwrap(), b"x");
    }

    #[test]
    fn typed_ahead() {
        assert_eq!(typed_text(b"ls\x1b[A -l\x1b[1;5C\x1bOB\x1bb\t\x7f\x03\n"), b"ls -l\t\n");
        assert_eq!(typed_text("é\x1b".as_bytes()), "é".as_bytes());
        assert_eq!(typed_text(b"x\x1b[1;"), b"x");
    }

    #[test]
    fn tab_round_trip() {
        let item = Item {
            display: "file".into(),
            desc: Some("d".into()),
            replacement: "dir/file".into(),
            kind: Kind::Exec,
            group: 1,
        };
        let matches = Matches {
            items: vec![item],
            groups: vec![String::new(), "files".into()],
        };
        let mut e = Enc::default();
        encode_tab(&mut e, &Tab::Matches(4, matches.clone()));
        match decode_tab(&mut Dec::new(&e.buf)) {
            Some(Tab::Matches(4, m)) => assert_eq!(m, matches),
            _ => panic!(),
        }
        let mut e = Enc::default();
        encode_found(&mut e, &Found::Names(Some(vec![b"a".to_vec()])));
        assert_eq!(
            decode_found(&mut Dec::new(&e.buf)),
            Some(Found::Names(Some(vec![b"a".to_vec()])))
        );
    }

    #[test]
    fn remote_tab_and_lookup_stash_unexpected_events() {
        use std::collections::VecDeque;

        type Stashed = Rc<RefCell<Vec<Option<(u8, Vec<u8>)>>>>;

        struct MockLink {
            incoming: RefCell<VecDeque<Reply>>,
            stashed: Stashed,
        }
        impl Link for MockLink {
            fn send(&self, _: u8, _: &[u8]) -> bool {
                true
            }
            fn reply(&self, _: Option<Duration>) -> Reply {
                self.incoming.borrow_mut().pop_front().unwrap_or(Reply::Timeout)
            }
            fn stash(&self, event: Option<(u8, Vec<u8>)>) {
                self.stashed.borrow_mut().push(event);
            }
        }

        let stashed = Rc::new(RefCell::new(Vec::new()));
        let mock = MockLink {
            incoming: RefCell::new(VecDeque::from([
                Reply::Frame(msg::EXIT, vec![0, 0, 0, 7]),
                Reply::Disconnected,
            ])),
            stashed: Rc::clone(&stashed),
        };
        LINK.set(Some(Box::new(mock)));
        let _ = remote_tab(b"ls", b"");
        let _ = lookup(Query::Dir, b"/tmp");
        LINK.set(None);
        assert_eq!(*stashed.borrow(), vec![Some((msg::EXIT, vec![0, 0, 0, 7])), None]);
    }

    #[test]
    fn remote_tab_drains_stale_reply_and_handles_timeout() {
        use std::collections::VecDeque;

        struct DrainLink {
            before_send: RefCell<VecDeque<Reply>>,
            after_send: RefCell<VecDeque<Reply>>,
            sent_seq: Cell<Option<u64>>,
        }
        impl Link for DrainLink {
            fn send(&self, kind: u8, data: &[u8]) -> bool {
                assert_eq!(kind, msg::TAB);
                self.sent_seq.set(Dec::new(data).u64());
                true
            }
            fn reply(&self, wait: Option<Duration>) -> Reply {
                assert!(wait.is_some());
                let q = if self.sent_seq.get().is_some() {
                    &self.after_send
                } else {
                    &self.before_send
                };
                q.borrow_mut().pop_front().unwrap_or(Reply::Timeout)
            }
            fn stash(&self, _: Option<(u8, Vec<u8>)>) {}
        }

        let seq = TAB_SEQ.get().wrapping_add(1);
        let mut stale_queued = Enc::default();
        stale_queued.u64(seq.wrapping_sub(1));
        encode_tab(&mut stale_queued, &Tab::Expand(0, "stale-queued".into()));
        let mut stale_inflight = Enc::default();
        stale_inflight.u64(seq.wrapping_sub(1));
        encode_tab(&mut stale_inflight, &Tab::Expand(0, "stale-inflight".into()));
        let mut fresh = Enc::default();
        fresh.u64(seq);
        encode_tab(&mut fresh, &Tab::Expand(0, "fresh".into()));
        let link = DrainLink {
            before_send: RefCell::new(VecDeque::from([Reply::Frame(msg::TAB_REPLY, stale_queued.buf)])),
            after_send: RefCell::new(VecDeque::from([
                Reply::Frame(msg::TAB_REPLY, stale_inflight.buf),
                Reply::Frame(msg::TAB_REPLY, fresh.buf),
            ])),
            sent_seq: Cell::new(None),
        };
        LINK.set(Some(Box::new(link)));
        let got = remote_tab(b"fr", b"");
        LINK.set(None);
        assert!(matches!(got, Tab::Expand(0, ref s) if s == "fresh"));
    }

    #[test]
    fn remote_widget_round_trip_and_validation() {
        use std::collections::VecDeque;

        struct WidgetLink {
            replies: RefCell<VecDeque<Reply>>,
        }
        impl Link for WidgetLink {
            fn send(&self, kind: u8, _: &[u8]) -> bool {
                assert_eq!(kind, msg::WIDGET);
                true
            }
            fn reply(&self, _: Option<Duration>) -> Reply {
                self.replies.borrow_mut().pop_front().unwrap_or(Reply::Timeout)
            }
            fn stash(&self, _: Option<(u8, Vec<u8>)>) {}
        }

        let seq = WIDGET_SEQ.get().wrapping_add(1);
        let mut stale = Enc::default();
        stale.u64(seq.wrapping_sub(1));
        encode_widget_reply(
            &mut stale,
            Some(&Edit {
                range: 0..2,
                text: "stale".into(),
                pos: 5,
            }),
        );
        let mut fresh = Enc::default();
        fresh.u64(seq);
        encode_widget_reply(
            &mut fresh,
            Some(&Edit {
                range: 0..2,
                text: "sudo hi".into(),
                pos: 7,
            }),
        );
        // After the pre-send drain (Timeout), stale in-flight reply is ignored and fresh reply is returned.
        let link = WidgetLink {
            replies: RefCell::new(VecDeque::from([
                Reply::Timeout,
                Reply::Frame(msg::WIDGET_REPLY, stale.buf),
                Reply::Frame(msg::WIDGET_REPLY, fresh.buf),
            ])),
        };
        LINK.set(Some(Box::new(link)));
        let got = remote_widget("toggle-sudo", "hi", 2).unwrap();
        LINK.set(None);
        assert_eq!((got.range, got.text.as_str(), got.pos), (0..2, "sudo hi", 7));

        // Invalid UTF-8 boundary / out-of-range edit is rejected cleanly.
        assert!(!valid_edit(
            "é",
            &Edit {
                range: 0..1,
                text: "x".into(),
                pos: 1,
            }
        ));
        assert!(!valid_edit(
            "ab",
            &Edit {
                range: 0..2,
                text: "é".into(),
                pos: 1,
            }
        ));
    }
}

#[cfg(fuzzing)]
pub(crate) fn fuzz_decode(data: &[u8]) {
    let _ = typed_text(data);
    let _ = LineReply::decode(data);
    let _ = decode_request(&mut Dec::new(data));
    if let Some(tab) = decode_tab(&mut Dec::new(data)) {
        let mut e = Enc::default();
        encode_tab(&mut e, &tab);
        assert!(decode_tab(&mut Dec::new(&e.buf)).is_some());
    }
    if let Some(found) = decode_found(&mut Dec::new(data)) {
        let mut e = Enc::default();
        encode_found(&mut e, &found);
        assert_eq!(decode_found(&mut Dec::new(&e.buf)), Some(found));
    }
    if let Some(edit) = decode_widget_reply(&mut Dec::new(data)) {
        let mut e = Enc::default();
        encode_widget_reply(&mut e, edit.as_ref());
        assert!(decode_widget_reply(&mut Dec::new(&e.buf)).is_some());
    }
    let _ = decode_changes(&mut Dec::new(data));
    let _ = decode_list(data);
}
