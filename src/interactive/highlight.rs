//! Syntax highlighting for the line editor.
//!
//! Like the completer, the highlighter never touches `Shell`: it uses the
//! `Names` snapshot, plus the text of the command read so far (for `PS2`
//! lines) and the colours, all set before each prompt. It gives each byte
//! a role (a name in `crate::style::ROLES`) with a rough tokenizer that
//! follows quoting, expansions, operators, redirections, here-documents,
//! comments and reserved words, and gives command names a role by what they
//! are (built-in, function, alias, ...). A name under the cursor is not
//! marked as unknown, since it may still be being typed. Likewise, `$NAME`
//! and `${NAME}` are marked when `NAME` is not set, unless an earlier part
//! of the text assigns it (`NAME=`, also as an argument, or `for NAME`).
//!
//! Syntax errors come from a dry parse of the text with the real parser
//! (which runs nothing): the `error` modifier goes from the first error to
//! the end, except while the word with the error is the one being typed.
//! Incomplete text, which would get a `PS2` prompt, has no error.
//!
//! The `warning` modifier marks what is valid but most likely a mistake:
//! `mapfile` (or `readarray`) as a command of a pipeline, where it fills its
//! array in a subshell, which is then lost (unless it has a callback, `-C`,
//! which may be what it is run for).
//!
//! With `setopt highlight.paths`, the `path` modifier marks arguments and
//! redirection targets that name existing files, and `path.prefix` the
//! word under the cursor if it begins the name of one. What is looked up
//! is cached until the next prompt, and each redraw looks up a few names
//! at most, so that a slow file system doesn't hold up typing.
//!
//! The colours are the styles of the roles, with those of the modifiers
//! (such as `error`) added. Highlighting is off with `setopt
//! editor.no_highlight`, or if `$NO_COLOR` is set and not empty.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use rustyline::highlight::{CmdKind, Highlighter};

use super::complete::{PRECOMMANDS, RESERVED, ShellHelper, is_executable, precommand_option_arg};
use crate::lexer::{AliasMap, Parser};
use crate::style::{ROLES, Role, Style};
use crate::sys;

/// The roles the highlighter gives.
pub mod role {
    use crate::style::Role;

    pub const BUILTIN: Role = Role::of("command.builtin");
    pub const FUNCTION: Role = Role::of("command.function");
    pub const ALIAS: Role = Role::of("command.alias");
    pub const EXTERNAL: Role = Role::of("command.external");
    pub const PRECOMMAND: Role = Role::of("command.precommand");
    pub const DIRECTORY: Role = Role::of("command.directory");
    pub const HISTORY: Role = Role::of("command.history");
    pub const UNKNOWN: Role = Role::of("command.unknown");
    pub const KEYWORD: Role = Role::of("keyword");
    pub const ARG: Role = Role::of("arg");
    pub const OPTION: Role = Role::of("arg.option");
    pub const SINGLE: Role = Role::of("string.single");
    pub const DOUBLE: Role = Role::of("string.double");
    pub const HEREDOC: Role = Role::of("string.heredoc");
    pub const ESCAPE: Role = Role::of("string.escape");
    pub const VAR: Role = Role::of("var");
    pub const SPECIAL: Role = Role::of("var.special");
    pub const ARRAY: Role = Role::of("var.array");
    pub const EXPORTED: Role = Role::of("var.exported");
    pub const READONLY: Role = Role::of("var.readonly");
    pub const UNSET: Role = Role::of("var.unset");
    pub const SUBST: Role = Role::of("subst.command");
    pub const PROCESS: Role = Role::of("subst.process");
    pub const ARITH: Role = Role::of("subst.arith");
    pub const TILDE: Role = Role::of("expand.tilde");
    pub const BRACE: Role = Role::of("expand.brace");
    pub const GLOB: Role = Role::of("expand.glob");
    pub const OP: Role = Role::of("op");
    pub const CONTROL: Role = Role::of("op.control");
    pub const PIPE: Role = Role::of("op.pipe");
    pub const REDIR: Role = Role::of("redir");
    pub const FD: Role = Role::of("redir.fd");
    pub const ASSIGN: Role = Role::of("assign");
    pub const COMMENT: Role = Role::of("comment");
    pub const SELECTED: Role = Role::of("menu.selected");
    pub const DESCRIPTION: Role = Role::of("menu.description");
    pub const PREFIX: Role = Role::of("menu.prefix");
    pub const GROUP: Role = Role::of("menu.group");
    pub const MENU_DIRECTORY: Role = Role::of("menu.directory");
    pub const MENU_EXECUTABLE: Role = Role::of("menu.executable");
    pub const SUGGESTION: Role = Role::of("suggestion");
}

/// The modifiers, as bits of [`Cell::mods`] by their position here. Their
/// styles are added to the role's.
pub const MODIFIERS: [Role; 5] = [
    Role::of("error"),
    Role::of("path"),
    Role::of("path.prefix"),
    Role::of("match"),
    Role::of("warning"),
];

/// The bit of the `error` modifier.
pub const ERROR: u8 = 1;
/// The bit of the `path` modifier.
pub const PATH: u8 = 2;
/// The bit of the `path.prefix` modifier.
pub const PATH_PREFIX: u8 = 4;
/// The bit of the `warning` modifier.
pub const WARNING: u8 = 16;

/// What a byte of the line is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Cell {
    pub role: Role,
    /// Bits for [`MODIFIERS`].
    pub mods: u8,
}

/// What a command name is, as far as the line editor can tell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CommandKind {
    /// A built-in, also an extension's.
    Builtin,
    Function,
    /// An alias, or a suffix alias.
    Alias,
    External,
    /// A directory that `setopt cd.auto` changes to.
    Directory,
    /// A history reference, expanded once the line is entered.
    History,
    Unknown,
}

impl CommandKind {
    fn role(self) -> Role {
        match self {
            CommandKind::Builtin => role::BUILTIN,
            CommandKind::Function => role::FUNCTION,
            CommandKind::Alias => role::ALIAS,
            CommandKind::External => role::EXTERNAL,
            CommandKind::Directory => role::DIRECTORY,
            CommandKind::History => role::HISTORY,
            CommandKind::Unknown => role::UNKNOWN,
        }
    }
}

/// What a variable that is set is, for its role. A variable with more than
/// one of these attributes takes the first (as ble.sh does): read-only,
/// then array (also associative), then exported.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VarKind {
    Plain,
    Readonly,
    Array,
    Exported,
}

impl VarKind {
    pub fn new(readonly: bool, array: bool, exported: bool) -> VarKind {
        match (readonly, array, exported) {
            (true, _, _) => VarKind::Readonly,
            (_, true, _) => VarKind::Array,
            (_, _, true) => VarKind::Exported,
            _ => VarKind::Plain,
        }
    }

    /// The kind of `var`.
    pub fn of(var: &crate::vars::Var) -> VarKind {
        use crate::vars::Value;
        let array = matches!(var.value, Some(Value::Array(_) | Value::Assoc(_)));
        VarKind::new(var.readonly, array, var.exported)
    }

    fn role(self) -> Role {
        match self {
            VarKind::Plain => role::VAR,
            VarKind::Readonly => role::READONLY,
            VarKind::Array => role::ARRAY,
            VarKind::Exported => role::EXPORTED,
        }
    }
}

/// The styles of the roles, resolved, with their SGR parameters (without
/// `ESC [` and `m`).
#[derive(Debug)]
pub struct Colors {
    /// By position in [`ROLES`].
    styles: Vec<Style>,
    sgr: Vec<Vec<u8>>,
    /// The SGR parameters of the cells with modifiers that have been drawn.
    merged: RefCell<HashMap<Cell, Vec<u8>>>,
}

/// The built-in colours for a dark background.
impl Default for Colors {
    fn default() -> Colors {
        let styles = crate::style::Styles::default();
        let r = styles.resolver(Some("default-dark"));
        Colors::new(|n| r.get(n))
    }
}

impl Colors {
    /// The colours of the styles that `style` gives.
    pub fn new(style: impl Fn(&str) -> Style) -> Colors {
        let styles: Vec<Style> = ROLES.iter().map(|r| style(r)).collect();
        Colors {
            sgr: styles.iter().map(|s| s.sgr().into_bytes()).collect(),
            styles,
            merged: RefCell::default(),
        }
    }

    /// Each role's name and style.
    pub fn roles(&self) -> impl Iterator<Item = (&'static str, &Style)> {
        ROLES.iter().copied().zip(&self.styles)
    }

    /// The colours of the completion menu and suggestions with `$NO_COLOR`
    /// set: the selection in reverse video, and suggestions in grey.
    pub fn no_color() -> Colors {
        Colors::new(|n| match n {
            "menu.selected" => Style::parse(&["reverse"]).unwrap_or_default(),
            "suggestion" => Style::parse(&["bright-black"]).unwrap_or_default(),
            _ => Style::default(),
        })
    }

    /// The SGR parameters of `role`.
    pub fn sgr(&self, role: Role) -> &[u8] {
        role.index().map_or(&[], |i| &self.sgr[i])
    }

    /// The SGR parameters of `cell`: its role's, with its modifiers'
    /// added.
    fn cell(&self, cell: Cell) -> Cow<'_, [u8]> {
        if cell.mods == 0 {
            return Cow::Borrowed(self.sgr(cell.role));
        }
        let mut merged = self.merged.borrow_mut();
        let sgr = merged.entry(cell).or_insert_with(|| {
            let mut s = cell.role.index().map(|i| self.styles[i].clone()).unwrap_or_default();
            for (bit, m) in MODIFIERS.iter().enumerate() {
                if cell.mods & (1 << bit) != 0
                    && let Some(i) = m.index()
                {
                    s = s.add(&self.styles[i]);
                }
            }
            s.sgr().into_bytes()
        });
        Cow::Owned(sgr.clone())
    }
}

/// The names in a directory, sorted, or None if it can't be read.
type Listing = Option<Vec<Vec<u8>>>;

/// What the highlighter asks about a file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Query {
    /// Whether it is an executable regular file.
    Executable,
    Dir,
    /// Whether it exists (`lstat`).
    Exists,
    /// The names in a directory.
    List,
}

/// The answer to a `Query`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Found {
    Bool(bool),
    Names(Listing),
}

/// In the SSH mode's client, asks the server about a file: None if the
/// answer hasn't come yet (it may at a later redraw).
pub type Lookup = fn(Query, &[u8]) -> Option<Found>;

/// Answers `q` about `path` from the file system.
pub fn look_up(q: Query, path: &[u8]) -> Found {
    match q {
        Query::Executable => Found::Bool(is_executable(path)),
        Query::Dir => Found::Bool(sys::is_dir(path)),
        Query::Exists => Found::Bool(sys::lstat(path).is_some()),
        Query::List => Found::Names(sys::read_dir(path)),
    }
}

impl ShellHelper {
    /// Answers `q` about `path`, from the server in the SSH mode's client.
    fn ask_fs(&self, q: Query, path: &[u8]) -> Option<Found> {
        match self.lookup {
            Some(f) => f(q, path),
            None => Some(look_up(q, path)),
        }
    }

    fn fs_bool(&self, q: Query, path: &[u8]) -> Option<bool> {
        Some(self.ask_fs(q, path)? == Found::Bool(true))
    }
}

/// What the highlighter needs besides `Names`, refreshed before each prompt.
#[derive(Default)]
pub struct State {
    pub colors: std::rc::Rc<Colors>,
    /// Whether the line is highlighted (the colours are also those of the
    /// completion menu and suggestions).
    pub on: bool,
    /// The earlier lines of an incomplete command.
    pub context: Vec<u8>,
    /// What each command name looked up since the prompt is.
    pub known: RefCell<HashMap<Vec<u8>, CommandKind>>,
    /// The last text parsed for errors, and its error.
    pub parsed: RefCell<(Vec<u8>, Option<Range<usize>>)>,
    /// Whether each path looked up since the prompt exists.
    pub paths: RefCell<HashMap<Vec<u8>, bool>>,
    /// The names in each directory listed since the prompt.
    pub dirs: RefCell<HashMap<Vec<u8>, Listing>>,
    /// How many more paths or directories this redraw may look up.
    budget: std::cell::Cell<u32>,
}

/// How many paths or directories that aren't cached yet a redraw may look
/// up, so that a slow file system doesn't hold up typing. A word past it
/// is marked at a later redraw.
const PATH_BUDGET: u32 = 16;

/// Texts longer than this are not parsed for errors.
const MAX_PARSE: usize = 64 * 1024;

/// The modifiers for a word that names a path, given the path and whether
/// the cursor is on the word.
pub type PathCheck<'a> = dyn Fn(&[u8], bool) -> u8 + 'a;

/// What `classify` needs to know about the shell.
pub struct Facts<'a> {
    pub command: &'a dyn Fn(&[u8]) -> CommandKind,
    /// What a variable is, or None if it is not set.
    pub var: &'a dyn Fn(&[u8]) -> Option<VarKind>,
    /// `setopt expand.braces`.
    pub braces: bool,
    /// `setopt syntax.repeat`: `repeat` is a reserved word.
    pub repeat: bool,
    /// `setopt syntax.fd_vars`: `{name}>file` is a redirection.
    pub fd_vars: bool,
    /// Not `set -f`.
    pub glob: bool,
    /// With `setopt highlight.paths`, the modifiers (`PATH` or
    /// `PATH_PREFIX`) for words that name paths.
    pub path: Option<&'a PathCheck<'a>>,
    /// `$HOME`, for a `~` in such a word.
    pub home: Option<&'a [u8]>,
}

/// What follows `for` or `case`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    None,
    For,
    ForName,
    Case,
    CaseWord,
    /// The count after `repeat`.
    Repeat,
    /// After the count of `repeat`, where `do` or `{` opens the body.
    RepeatCount,
    /// After `for ((...))`, where `do` or `{` opens the body (also after a
    /// `;`).
    ArithFor,
    /// The names after `function`.
    Function,
    /// Inside `[[ ... ]]`, where `<`, `>`, `(`, `)`, `&&` and `||` are
    /// operators of the expression.
    Cond,
    /// The options after `__luish_cache`, up to its `{`.
    Cache,
}

struct Scan<'a> {
    s: &'a [u8],
    cls: Vec<Cell>,
    facts: &'a Facts<'a>,
    /// The names assigned so far in the text.
    assigned: Vec<Vec<u8>>,
    /// The functions defined so far in the text, outside subshells.
    functions: Vec<Vec<u8>>,
    /// The aliases defined so far in the text, outside subshells, that are
    /// in effect: from the first complete command after the definition.
    aliases: Vec<Vec<u8>>,
    /// The aliases defined in the current complete command.
    new_aliases: Vec<Vec<u8>>,
    /// Whether the arguments of the current command define aliases (it is
    /// `alias`, with no options so far).
    alias_args: bool,
    /// The precommand of the current command (`exec`, `sudo` ...), and
    /// whether the next word is the argument of one of its options.
    precommand_name: &'static [u8],
    option_arg: bool,
    /// How many compound commands (`if`, `while`, `{` ...) are open.
    depth: usize,
    /// The depths at which the `{ ... }` bodies of `repeat` are open: in
    /// one, a `}` ends the command it follows, as the parser reads it.
    brace_bodies: Vec<usize>,
    /// How many nested lists (subshells, substitutions) are open.
    nested: usize,
    /// The cursor's position in the text.
    cursor: Option<usize>,
    /// Pending here-documents: the delimiter, and whether tabs are stripped.
    heredocs: Vec<(Vec<u8>, bool)>,
    in_backquote: bool,
    /// The command being scanned comes after a `|`, with only assignments,
    /// `builtin` or `command` before its name.
    piped: bool,
    /// The `mapfile` with a warning whose options are being scanned.
    mapfile: Option<Mapfile>,
}

/// A `mapfile` after a `|`, marked with a warning, while its options are
/// scanned (for `-C`, which takes the warning away).
struct Mapfile {
    name: Range<usize>,
    /// The next word is the argument of an option.
    arg: bool,
}

/// A scanned word: its unquoted text, and whether it had quotes or
/// expansions.
struct Word {
    end: usize,
    text: Vec<u8>,
    quoted: bool,
    expanded: bool,
}

/// If a word is an assignment (`NAME=`, `NAME+=` or `NAME[...]=`), the end
/// of the name and the position of the `=`.
fn assignment(raw: &[u8]) -> Option<(usize, usize)> {
    let eq = raw.iter().position(|&c| c == b'=')?;
    let n = raw
        .iter()
        .position(|&c| !crate::lexer::is_name_char(c))
        .unwrap_or(raw.len());
    let name = raw[..eq].strip_suffix(b"+").unwrap_or(&raw[..eq]);
    let ok = crate::lexer::is_valid_name(&raw[..n]) && (n == name.len() || raw[n] == b'[' && name.ends_with(b"]"));
    ok.then_some((n, eq))
}

fn is_blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn ends_word(c: u8) -> bool {
    b" \t\n;&|()<>".contains(&c)
}

/// Whether `<` or `>` at `i` starts a process substitution.
fn is_procsubst(s: &[u8], i: usize) -> bool {
    matches!(s[i], b'<' | b'>') && s.get(i + 1) == Some(&b'(')
}

/// Where the operator after `{name}` at `i` is, if it is a redirection
/// (`setopt syntax.fd_vars`).
fn fd_var_op(s: &[u8], i: usize) -> Option<usize> {
    let close = i + 1 + s[i + 1..].iter().position(|&c| c == b'}')?;
    let op = close + 1;
    (crate::lexer::is_valid_name(&s[i + 1..close]) && matches!(s.get(op), Some(b'<' | b'>')) && !is_procsubst(s, op))
        .then_some(op)
}

/// Whether `name` (in `${...}` or after `$`) is a special parameter or a
/// positional one.
fn is_special(name: &[u8]) -> bool {
    match name {
        [c] => b"@*#?-$!".contains(c) || c.is_ascii_digit(),
        _ => !name.is_empty() && name.iter().all(u8::is_ascii_digit),
    }
}

impl Scan<'_> {
    fn paint(&mut self, a: usize, b: usize, role: Role) {
        let b = b.min(self.s.len());
        for c in &mut self.cls[a..b] {
            c.role = role;
        }
    }

    /// Paints the bytes in `a..b` that have no role yet.
    fn paint_plain(&mut self, a: usize, b: usize, role: Role) {
        for c in &mut self.cls[a..b.min(self.s.len())] {
            if c.role == Role::NONE {
                c.role = role;
            }
        }
    }

    /// Whether the byte at `i` has no role yet: in a word, that it is
    /// literal and not quoted.
    fn bare(&self, i: usize) -> bool {
        self.cls[i].role == Role::NONE
    }

    /// Closes a compound command (`fi`, `done`, `}` ...), forgetting the
    /// `repeat { ... }` bodies that end with it.
    fn close_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        while self.brace_bodies.last().is_some_and(|&d| d > self.depth) {
            self.brace_bodies.pop();
        }
    }

    fn find(&self, from: usize, c: u8) -> Option<usize> {
        self.s[from..].iter().position(|&b| b == c).map(|p| from + p)
    }

    /// Scans commands from `i` up to `end` (a `)` or backquote closing a
    /// nested list) or the end of the text. Returns where it stopped.
    fn list(&mut self, i: usize, end: Option<u8>) -> usize {
        let nest = end.is_some() as usize;
        self.nested += nest;
        // The first command of the list isn't the one after an outer `|`.
        let piped = std::mem::take(&mut self.piped);
        let e = self.commands(i, end);
        self.piped = piped;
        self.nested -= nest;
        e
    }

    fn commands(&mut self, mut i: usize, end: Option<u8>) -> usize {
        let s = self.s;
        let mut cmd = true;
        let mut precommand = false;
        let mut after = After::None;
        let mut pattern = false;
        while i < s.len() {
            let c = s[i];
            // The `}` of `${ ...; }` ends it only where a command can start.
            if Some(c) == end && !(pattern && c == b')') && (c != b'}' || cmd) {
                return i;
            }
            if after == After::Cond && matches!(c, b'<' | b'>' | b'(' | b')' | b'&' | b'|' | b'0'..=b'9') {
                let len = match s.get(i + 1) {
                    Some(&n) if n == c && matches!(c, b'&' | b'|') => 2,
                    _ if c.is_ascii_digit() => 0,
                    _ => 1,
                };
                if len > 0 {
                    self.paint(i, i + len, role::OP);
                    i += len;
                } else {
                    i = self.command_word(i, &mut cmd, &mut precommand, &mut after, &mut pattern);
                }
                continue;
            }
            match c {
                b' ' | b'\t' => i += 1,
                b'\n' => {
                    i = self.heredoc_bodies(i + 1);
                    if !pattern && after == After::None {
                        cmd = true;
                    }
                    if self.nested == 0 && self.depth == 0 {
                        let new = std::mem::take(&mut self.new_aliases);
                        self.aliases.extend(new);
                    }
                    precommand = false;
                }
                b'#' => {
                    let e = self.find(i, b'\n').unwrap_or(s.len());
                    self.paint(i, e, role::COMMENT);
                    i = e;
                }
                b';' | b'&' | b'|' => {
                    let next = s.get(i + 1).copied();
                    let pipe_amp = c == b'|' && next == Some(b'&');
                    // `&|` and `&!` (which may also be `&` and `!`: either way
                    // a command follows).
                    let amp_disown = c == b'&' && matches!(next, Some(b'|' | b'!'));
                    // `;;`, `;&`, `;|` and `;;&` end an arm of `case`.
                    let case_term = c == b';' && matches!(next, Some(b';' | b'&' | b'|'));
                    let len = match () {
                        _ if case_term && next == Some(b';') && s.get(i + 2) == Some(&b'&') => 3,
                        _ if next == Some(c) || pipe_amp || amp_disown || case_term => 2,
                        _ => 1,
                    };
                    let r = match (c, len) {
                        _ if pattern || case_term => role::OP,
                        (b'|', 1) => role::PIPE,
                        _ if pipe_amp => role::PIPE,
                        _ => role::CONTROL,
                    };
                    self.paint(i, i + len, r);
                    i += len;
                    if pattern && c == b'|' && len == 1 {
                        continue;
                    }
                    self.piped = !pattern && !case_term && ((c == b'|' && len == 1) || pipe_amp);
                    pattern = case_term;
                    cmd = !pattern;
                    precommand = false;
                    if !(after == After::ArithFor && c == b';' && len == 1) {
                        after = After::None;
                    }
                }
                // `for ((init; cond; step))`, then its `do` or `{`.
                b'(' if after == After::For && s.get(i + 1) == Some(&b'(') => {
                    let e = self.parens_end(i);
                    self.paint(i, e, role::ARITH);
                    i = e;
                    after = After::ArithFor;
                    cmd = false;
                }
                b'(' => {
                    self.paint(i, i + 1, role::OP);
                    i += 1;
                    let close = i + s[i..].iter().take_while(|&&c| is_blank(c)).count();
                    if !pattern && s.get(close) == Some(&b')') {
                        // A function definition: the body follows.
                        self.paint(close, close + 1, role::OP);
                        i = close + 1;
                        cmd = true;
                    } else if cmd && !pattern {
                        i = self.list(i, Some(b')'));
                        if s.get(i) == Some(&b')') {
                            self.paint(i, i + 1, role::OP);
                            i += 1;
                        }
                        cmd = false;
                        self.piped = false;
                    }
                }
                b')' => {
                    self.paint(i, i + 1, role::OP);
                    i += 1;
                    if pattern {
                        pattern = false;
                        cmd = true;
                    }
                }
                b'<' | b'>' if !is_procsubst(s, i) => i = self.redirect(i, i),
                b'{' if self.facts.fd_vars
                    && let Some(op) = fd_var_op(s, i) =>
                {
                    self.assigned.push(s[i + 1..op - 1].to_vec());
                    i = self.redirect(i, op);
                }
                b'0'..=b'9' => {
                    let d = i + s[i..].iter().take_while(|c| c.is_ascii_digit()).count();
                    if matches!(s.get(d), Some(b'<' | b'>')) && !is_procsubst(s, d) {
                        i = self.redirect(i, d);
                    } else {
                        i = self.command_word(i, &mut cmd, &mut precommand, &mut after, &mut pattern);
                    }
                }
                _ => {
                    let e = self.command_word(i, &mut cmd, &mut precommand, &mut after, &mut pattern);
                    if e == i {
                        // A backquote closing an outer substitution.
                        return i;
                    }
                    i = e;
                }
            }
        }
        i
    }

    /// Scans a word in a list and classifies it by its position.
    fn command_word(
        &mut self,
        start: usize,
        cmd: &mut bool,
        precommand: &mut bool,
        after: &mut After,
        pattern: &mut bool,
    ) -> usize {
        // Taken before the word is scanned, as a command in it has its own.
        let mapfile = self.mapfile.take();
        let w = self.word(start);
        let e = w.end;
        let plain = !w.quoted && !w.expanded;
        let text = &w.text[..];
        let raw = &self.s[start..e];
        let assign = assignment(raw);
        if let Some((name, _)) = assign {
            self.assigned.push(raw[..name].to_vec());
        }
        // An array, `a=(x y)`, also as an argument (`local a=(x y)`).
        let array = assign.is_some_and(|(_, eq)| eq + 1 == raw.len()) && self.s.get(e) == Some(&b'(');
        if *pattern {
            if plain && text == b"esac" {
                self.paint(start, e, role::KEYWORD);
                *pattern = false;
                *cmd = false;
            } else {
                self.globs(start, e);
            }
            return e;
        }
        match *after {
            After::For => {
                self.assigned.push(w.text.clone());
                *after = After::ForName;
                return e;
            }
            After::Case => {
                *after = After::CaseWord;
                return e;
            }
            // The count of `repeat`, then its `do` or `{`.
            After::Repeat => {
                *after = After::RepeatCount;
                return e;
            }
            After::RepeatCount if plain && (text == b"do" || text == b"{") => {
                // `repeat` counted the body's depth, so its `{` doesn't.
                self.paint(start, e, role::KEYWORD);
                if text == b"{" {
                    self.brace_bodies.push(self.depth);
                }
                *after = After::None;
                *cmd = true;
                return e;
            }
            After::ForName | After::CaseWord if plain && text == b"in" => {
                self.paint(start, e, role::KEYWORD);
                *pattern = *after == After::CaseWord;
                *after = After::None;
                return e;
            }
            After::Function if !(plain && text == b"{") => {
                self.paint_plain(start, e, role::FUNCTION);
                self.define_function(w.text);
                return e;
            }
            After::Function => *after = After::None,
            After::Cond => {
                if plain && text == b"]]" {
                    self.paint(start, e, role::KEYWORD);
                    *after = After::None;
                }
                return e;
            }
            After::Cache if plain && text == b"{" => {
                self.paint(start, e, role::KEYWORD);
                *after = After::None;
                *cmd = true;
                return e;
            }
            After::Cache => {
                if array {
                    self.paint(start, e, role::ASSIGN);
                    return self.array(e);
                }
                return e;
            }
            // `for` counted the body's depth, so its `{` doesn't.
            After::ArithFor if plain && (text == b"do" || text == b"{") => {
                self.paint(start, e, role::KEYWORD);
                *after = After::None;
                *cmd = true;
                return e;
            }
            After::ArithFor => *after = After::None,
            After::ForName if plain && text == b"do" => {
                self.paint(start, e, role::KEYWORD);
                *after = After::None;
                *cmd = true;
                return e;
            }
            _ => {}
        }
        // In the `{ ... }` body of a `repeat`, and in a brace group nested
        // in one, a `}` ends the command it follows (`repeat 3 { ls }`).
        if !*cmd && plain && text == b"}" && self.brace_bodies.last().is_some_and(|&d| d <= self.depth) {
            self.paint(start, e, role::KEYWORD);
            self.close_depth();
            *cmd = true;
            return e;
        }
        // `exec -a NAME`: NAME is an argument, not the command.
        let option_arg = *precommand && std::mem::take(&mut self.option_arg);
        if *precommand && !option_arg && raw.starts_with(b"-") {
            self.option_arg = precommand_option_arg(self.precommand_name, text);
        }
        if !*cmd || option_arg || (*precommand && raw.starts_with(b"-")) {
            if *cmd {
                // `command -v mapfile` runs nothing.
                self.piped = false;
            }
            self.mapfile = mapfile.and_then(|m| self.mapfile_option(m, text));
            if self.alias_args {
                if raw.starts_with(b"-") || raw.starts_with(b"+") {
                    self.alias_args = false;
                } else if let Some(eq) = w.text.iter().position(|&c| c == b'=')
                    && self.nested == 0
                {
                    self.new_aliases.push(w.text[..eq].to_vec());
                }
            }
            if array {
                return self.array(e);
            }
            self.arg(start, e, true);
            self.path(start, &w);
            return e;
        }
        self.alias_args = false;
        // An assignment leaves the command to come.
        let piped = assign.is_some() && self.piped;
        let was_piped = std::mem::replace(&mut self.piped, piped);
        if plain && text == b"__luish_cache" {
            self.paint(start, e, role::KEYWORD);
            *after = After::Cache;
            *cmd = false;
            *precommand = false;
        } else if plain
            && (RESERVED.contains(&text)
                || text == b"{"
                || text == b"}"
                || text == b"!"
                || (self.facts.repeat && text == b"repeat"))
        {
            self.paint(start, e, role::KEYWORD);
            match text {
                b"if" | b"while" | b"until" | b"for" | b"case" | b"select" | b"repeat" | b"{" => self.depth += 1,
                b"fi" | b"done" | b"esac" | b"}" => self.close_depth(),
                _ => {}
            }
            match text {
                b"for" => *after = After::For,
                b"case" => *after = After::Case,
                b"repeat" => *after = After::Repeat,
                b"function" => *after = After::Function,
                b"[[" => *after = After::Cond,
                _ => {}
            }
            *cmd = !matches!(
                text,
                b"for" | b"case" | b"repeat" | b"fi" | b"done" | b"esac" | b"}" | b"[["
            );
            *precommand = false;
        } else if let Some((_, eq)) = assign {
            self.paint(start, start + eq + 1, role::ASSIGN);
            if array {
                return self.array(e);
            }
            self.tildes(start + eq + 1, e, true);
        } else if w.expanded {
            *cmd = false;
            *precommand = false;
        } else {
            let rest = &self.s[e..];
            let definition = rest.iter().find(|&&c| !is_blank(c)) == Some(&b'(');
            let kind = if definition {
                self.define_function(text.to_vec());
                CommandKind::Function
            } else {
                self.command_kind(text)
            };
            let known = kind != CommandKind::Unknown;
            *precommand = known && !definition && PRECOMMANDS.contains(&text);
            if *precommand {
                self.precommand_name = PRECOMMANDS.iter().find(|&&p| p == text).copied().unwrap_or_default();
                self.option_arg = false;
            }
            let r = if *precommand { role::PRECOMMAND } else { kind.role() };
            if known || !self.cursor.is_some_and(|c| (start..=e).contains(&c)) {
                self.paint_plain(start, e, r);
            }
            *cmd = *precommand;
            self.alias_args = text == b"alias";
            if *precommand {
                // After these, the built-in still runs in the pipeline.
                self.piped = was_piped && matches!(text, b"builtin" | b"command");
            } else if was_piped && kind == CommandKind::Builtin && matches!(text, b"mapfile" | b"readarray") {
                for c in &mut self.cls[start..e] {
                    c.mods |= WARNING;
                }
                self.mapfile = Some(Mapfile {
                    name: start..e,
                    arg: false,
                });
            }
        }
        e
    }

    /// Follows the options of a `mapfile` with a warning, given the next
    /// word of the command, unquoted: `-C` takes the warning away, as the
    /// callback may be what `mapfile` is run for. Returns what is left to
    /// follow, or None when the options are over.
    fn mapfile_option(&mut self, m: Mapfile, word: &[u8]) -> Option<Mapfile> {
        if m.arg {
            return Some(Mapfile { arg: false, ..m });
        }
        if word.len() < 2 || word[0] != b'-' || word == b"--" {
            return None;
        }
        for (k, &c) in word.iter().enumerate().skip(1) {
            match c {
                b't' => {}
                b'C' => {
                    for c in &mut self.cls[m.name] {
                        c.mods &= !WARNING;
                    }
                    return None;
                }
                // The rest of the word, or the next one, is its argument.
                b'd' | b'n' | b'O' | b's' | b'u' | b'c' => {
                    return Some(Mapfile {
                        arg: k + 1 == word.len(),
                        ..m
                    });
                }
                _ => return None,
            }
        }
        Some(m)
    }

    fn define_function(&mut self, name: Vec<u8>) {
        if self.nested == 0 {
            self.functions.push(name);
        }
    }

    /// What the command `name` is, counting the functions and aliases
    /// defined earlier in the text. A function defined there takes the
    /// place of an external command, but not of a built-in, which may be
    /// special.
    fn command_kind(&self, name: &[u8]) -> CommandKind {
        let k = (self.facts.command)(name);
        if k != CommandKind::History && self.aliases.iter().any(|a| a == name) {
            CommandKind::Alias
        } else if matches!(k, CommandKind::External | CommandKind::Directory | CommandKind::Unknown)
            && self.functions.iter().any(|f| f == name)
        {
            CommandKind::Function
        } else {
            k
        }
    }

    /// Paints the argument `start..end`: its expansions (tilde, braces
    /// and globs), then the rest as an argument, or as an option if it
    /// starts with `-` and `option`.
    fn arg(&mut self, start: usize, end: usize, option: bool) {
        self.tildes(start, end, false);
        if self.facts.braces {
            self.braces(start, end);
        }
        if self.facts.glob {
            self.globs(start, end);
        }
        let s = &self.s[start..end];
        let r = match option && s.len() > 1 && s[0] == b'-' {
            true => role::OPTION,
            false => role::ARG,
        };
        self.paint_plain(start, end, r);
    }

    /// Paints a tilde prefix at `start`, and if `colons` (in an
    /// assignment's value) also after each `:` up to `end`.
    fn tildes(&mut self, start: usize, end: usize, colons: bool) {
        let mut i = start;
        loop {
            if i < end && self.s[i] == b'~' {
                let e = i + self.s[i..end].iter().take_while(|&&c| c != b'/' && c != b':').count();
                if (i..e).all(|k| self.bare(k)) {
                    self.paint(i, e, role::TILDE);
                }
            }
            match self.s[i..end].iter().position(|&c| c == b':') {
                Some(p) if colons => i += p + 1,
                _ => return,
            }
        }
    }

    /// Paints the unquoted pattern characters in `start..end`: `*`, `?`
    /// and bracket expressions.
    fn globs(&mut self, start: usize, end: usize) {
        let s = self.s;
        // So that each `[` doesn't look to the end for a `]`.
        let last = (start..end).rev().find(|&k| s[k] == b']' && self.bare(k));
        let mut i = start;
        while i < end {
            if !self.bare(i) {
                i += 1;
                continue;
            }
            match s[i] {
                b'*' | b'?' => self.paint(i, i + 1, role::GLOB),
                b'[' => {
                    let mut j = i + 1;
                    if matches!(s.get(j), Some(b'!' | b'^')) {
                        j += 1;
                    }
                    if s.get(j) == Some(&b']') {
                        j += 1;
                    }
                    let close = last
                        .filter(|&l| l >= j)
                        .and_then(|l| (j..=l).find(|&k| s[k] == b']' && self.bare(k)));
                    if let Some(close) = close {
                        self.paint_plain(i, close + 1, role::GLOB);
                        i = close;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Paints the braces and separators of brace expansions in
    /// `start..end` (`{a,b}`, `{1..3}`).
    fn braces(&mut self, start: usize, end: usize) {
        let s = self.s;
        // The open braces: where each is, and its separators.
        let mut open: Vec<(usize, Vec<std::ops::Range<usize>>)> = Vec::new();
        let mut k = start;
        while k < end {
            if self.bare(k) {
                match s[k] {
                    b'{' => open.push((k, Vec::new())),
                    b'}' => {
                        if let Some((o, seps)) = open.pop().filter(|o| !o.1.is_empty()) {
                            self.paint(o, o + 1, role::BRACE);
                            self.paint(k, k + 1, role::BRACE);
                            for r in seps {
                                self.paint(r.start, r.end, role::BRACE);
                            }
                        }
                    }
                    b',' => open.last_mut().into_iter().for_each(|o| o.1.push(k..k + 1)),
                    b'.' if s.get(k + 1) == Some(&b'.') && k + 1 < end && self.bare(k + 1) => {
                        open.last_mut().into_iter().for_each(|o| o.1.push(k..k + 2));
                        k += 1;
                    }
                    _ => {}
                }
            }
            k += 1;
        }
    }

    /// Scans the elements of an array, from its `(` to the `)`.
    fn array(&mut self, open: usize) -> usize {
        let s = self.s;
        self.paint(open, open + 1, role::OP);
        let mut i = open + 1;
        while i < s.len() {
            match s[i] {
                b' ' | b'\t' | b'\n' => i += 1,
                b'#' => {
                    let e = self.find(i, b'\n').unwrap_or(s.len());
                    self.paint(i, e, role::COMMENT);
                    i = e;
                }
                b')' => {
                    self.paint(i, i + 1, role::OP);
                    return i + 1;
                }
                _ => {
                    let w = self.word(i);
                    if w.end == i {
                        return i;
                    }
                    self.arg(i, w.end, false);
                    self.path(i, &w);
                    i = w.end;
                }
            }
        }
        i
    }

    /// Scans a word, painting its quoted parts and expansions.
    fn word(&mut self, start: usize) -> Word {
        let s = self.s;
        let mut w = Word {
            end: start,
            text: Vec::new(),
            quoted: false,
            expanded: false,
        };
        let mut j = start;
        while j < s.len() {
            let c = s[j];
            // `=(` only at the start of a word, as in the lexer.
            if is_procsubst(s, j) || (j == start && c == b'=' && s.get(j + 1) == Some(&b'(')) {
                w.expanded = true;
                j = self.nested(j, 2, role::PROCESS, b')');
                continue;
            }
            if ends_word(c) || (c == b'`' && self.in_backquote) {
                break;
            }
            match c {
                b'\\' => {
                    if s.get(j + 1) != Some(&b'\n') {
                        w.quoted = true;
                        w.text.extend(s.get(j + 1));
                        self.paint(j, j + 2, role::ESCAPE);
                    }
                    j += 2;
                }
                b'\'' => {
                    w.quoted = true;
                    let close = self.find(j + 1, b'\'');
                    let e = close.map_or(s.len(), |e| e + 1);
                    w.text.extend_from_slice(&s[j + 1..close.unwrap_or(s.len())]);
                    self.paint(j, e, role::SINGLE);
                    j = e;
                }
                b'"' => {
                    w.quoted = true;
                    j = self.double_quote(j, &mut w);
                }
                b'$' => {
                    let e = self.dollar(j);
                    if e == j + 1 {
                        w.text.push(b'$');
                    } else {
                        w.expanded = true;
                    }
                    j = e;
                }
                b'`' => {
                    w.expanded = true;
                    j = self.backquote(j);
                }
                _ => {
                    w.text.push(c);
                    j += 1;
                }
            }
        }
        w.end = j.min(s.len());
        w
    }

    fn double_quote(&mut self, start: usize, w: &mut Word) -> usize {
        let s = self.s;
        self.paint(start, start + 1, role::DOUBLE);
        let mut k = start + 1;
        while k < s.len() {
            match s[k] {
                b'"' => {
                    self.paint(k, k + 1, role::DOUBLE);
                    return k + 1;
                }
                b'\\' => match s.get(k + 1) {
                    Some(&n) if b"$`\"\\\n".contains(&n) => {
                        self.paint(k, k + 2, role::ESCAPE);
                        w.text.push(n);
                        k += 2;
                    }
                    Some(&n) => {
                        self.paint(k, k + 2, role::DOUBLE);
                        w.text.push(b'\\');
                        w.text.push(n);
                        k += 2;
                    }
                    None => {
                        self.paint(k, k + 1, role::DOUBLE);
                        w.text.push(b'\\');
                        k += 1;
                    }
                },
                b'$' => {
                    let e = self.dollar(k);
                    if e == k + 1 {
                        self.paint(k, e, role::DOUBLE);
                        w.text.push(b'$');
                    } else {
                        w.expanded = true;
                    }
                    k = e;
                }
                b'`' if self.in_backquote => return k,
                b'`' => {
                    w.expanded = true;
                    k = self.backquote(k);
                }
                c => {
                    self.paint(k, k + 1, role::DOUBLE);
                    w.text.push(c);
                    k += 1;
                }
            }
        }
        s.len()
    }

    /// The end of the parentheses that open at `i`, or of the text.
    fn parens_end(&self, i: usize) -> usize {
        let s = self.s;
        let mut depth = 0;
        let mut k = i;
        while k < s.len() {
            match s[k] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            k += 1;
            if depth == 0 {
                break;
            }
        }
        k
    }

    /// Scans an expansion starting with `$`. Returns `i + 1` if there is
    /// none (a literal `$`).
    fn dollar(&mut self, i: usize) -> usize {
        let s = self.s;
        let (e, r) = match (s.get(i + 1), s.get(i + 2)) {
            (Some(b'('), Some(b'(')) => (self.parens_end(i + 1), role::ARITH),
            (Some(b'('), _) => return self.nested(i, 2, role::SUBST, b')'),
            (Some(b'{'), Some(b' ' | b'\t' | b'\n' | b'|')) => return self.nested(i, 3, role::SUBST, b'}'),
            (Some(b'{'), _) => {
                let mut depth = 0;
                let mut k = i + 1;
                while k < s.len() {
                    match s[k] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        b'\\' => k += 1,
                        b'\'' => k = self.find(k + 1, b'\'').unwrap_or(s.len()),
                        _ => {}
                    }
                    k += 1;
                    if depth == 0 {
                        break;
                    }
                }
                let k = k.min(s.len());
                if depth == 0 && crate::lexer::is_valid_name(&s[i + 2..k - 1]) {
                    return self.name(i, i + 2..k - 1, k);
                }
                let inner = if depth == 0 { &s[i + 2..k - 1] } else { &s[i + 2..k] };
                if depth == 0 && is_special(inner) {
                    (k, role::SPECIAL)
                } else {
                    // `${#NAME}`, `${NAME[1]}`, `${NAME:-x}`...: the
                    // variable's kind, but not marked if unset.
                    let inner = match inner {
                        [b'#' | b'!', rest @ ..] => rest,
                        _ => inner,
                    };
                    let n = inner.iter().take_while(|&&c| crate::lexer::is_name_char(c)).count();
                    let name = &inner[..n];
                    let kind = crate::lexer::is_valid_name(name).then(|| (self.facts.var)(name));
                    (k, kind.flatten().map_or(role::VAR, VarKind::role))
                }
            }
            (Some(&c), _) if c.is_ascii_alphabetic() || c == b'_' => {
                let e = i
                    + 1
                    + s[i + 1..]
                        .iter()
                        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                        .count();
                return self.name(i, i + 1..e, e);
            }
            (Some(&c), _) if c.is_ascii_digit() || b"@*#?-$!".contains(&c) => (i + 2, role::SPECIAL),
            _ => return i + 1,
        };
        self.paint(i, e, r);
        e
    }

    /// Paints the expansion `i..e` of the variable named by `name` by what
    /// the variable is, marking it if it is unset (but not if assigned
    /// earlier in the text, or while the cursor is on it).
    fn name(&mut self, i: usize, name: std::ops::Range<usize>, e: usize) -> usize {
        let name = &self.s[name];
        let r = match (self.facts.var)(name) {
            Some(k) => k.role(),
            None if self.assigned.iter().any(|a| a == name) || self.cursor.is_some_and(|c| (i..=e).contains(&c)) => {
                role::VAR
            }
            None => role::UNSET,
        };
        self.paint(i, e, r);
        e
    }

    /// Scans a nested list whose opening delimiter, `len` bytes long, is
    /// at `i` (`$(`, `<(`, `>(`, `${ ` or `${|`), up to its `close`.
    fn nested(&mut self, i: usize, len: usize, r: Role, close: u8) -> usize {
        self.paint(i, i + len, r);
        let saved = std::mem::replace(&mut self.in_backquote, false);
        let k = self.list(i + len, Some(close));
        self.in_backquote = saved;
        if self.s.get(k) == Some(&close) {
            self.paint(k, k + 1, r);
            return k + 1;
        }
        k
    }

    fn backquote(&mut self, i: usize) -> usize {
        self.paint(i, i + 1, role::SUBST);
        let saved = std::mem::replace(&mut self.in_backquote, true);
        let k = self.list(i + 1, Some(b'`'));
        self.in_backquote = saved;
        if self.s.get(k) == Some(&b'`') {
            self.paint(k, k + 1, role::SUBST);
            return k + 1;
        }
        k
    }

    /// Scans a redirection whose fd number (if any) starts at `start` and
    /// whose operator starts at `op`, and its target.
    fn redirect(&mut self, start: usize, op: usize) -> usize {
        let s = self.s;
        let mut k = op + 1;
        let mut heredoc = None;
        let mut dup = false;
        let mut here_string = false;
        match (s[op], s.get(k)) {
            (b'<', Some(b'<')) if s.get(k + 1) == Some(&b'<') => {
                k += 2;
                here_string = true;
            }
            (b'<', Some(b'<')) => {
                k += 1;
                heredoc = Some(s.get(k) == Some(&b'-'));
                if heredoc == Some(true) {
                    k += 1;
                }
            }
            (_, Some(b'&')) => {
                dup = true;
                k += 1;
            }
            (b'<', Some(b'>')) | (b'>', Some(b'>' | b'|')) => k += 1,
            _ => {}
        }
        self.paint(start, op, role::FD);
        self.paint(op, k, role::REDIR);
        while k < s.len() && is_blank(s[k]) {
            k += 1;
        }
        if k >= s.len() || ends_word(s[k]) {
            return k;
        }
        let w = self.word(k);
        if dup {
            self.paint_plain(k, w.end, role::FD);
        } else if let Some(strip) = heredoc {
            self.heredocs.push((w.text, strip));
        } else if here_string {
            self.tildes(k, w.end, false);
        } else {
            self.tildes(k, w.end, false);
            self.path(k, &w);
        }
        w.end
    }

    /// Adds the path modifiers to the word `w` at `start` (an argument or
    /// a redirection's target) with `highlight.paths`, if it has no
    /// expansions other than a leading `~` and isn't an option.
    fn path(&mut self, start: usize, w: &Word) {
        let Some(check) = self.facts.path else { return };
        let cells = &self.cls[start..w.end];
        if w.expanded
            || w.text.is_empty()
            || (cells.iter()).any(|c| matches!(c.role, role::GLOB | role::BRACE | role::OPTION))
        {
            return;
        }
        let mut path = Cow::Borrowed(&w.text[..]);
        if cells[0].role == role::TILDE {
            // `~` alone; `~user` would mean looking the user up.
            let tilde = cells.iter().take_while(|c| c.role == role::TILDE).count();
            let Some(home) = self.facts.home.filter(|_| tilde == 1) else {
                return;
            };
            path = Cow::Owned([home, &w.text[1..]].concat());
        }
        let mods = check(&path, self.cursor.is_some_and(|c| (start..=w.end).contains(&c)));
        for c in &mut self.cls[start..w.end] {
            c.mods |= mods;
        }
    }

    /// Paints the bodies of pending here-documents, starting at `i` (after a
    /// newline). Returns where the commands continue.
    fn heredoc_bodies(&mut self, mut i: usize) -> usize {
        for (delim, strip) in std::mem::take(&mut self.heredocs) {
            while i < self.s.len() {
                let e = self.find(i, b'\n').unwrap_or(self.s.len());
                let mut line = &self.s[i..e];
                if strip {
                    line = &line[line.iter().take_while(|&&c| c == b'\t').count()..];
                }
                if line == &delim[..] {
                    self.paint(i, e, role::REDIR);
                    i = e + 1;
                    break;
                }
                self.paint(i, e + 1, role::HEREDOC);
                i = e + 1;
            }
        }
        i.min(self.s.len())
    }
}

/// Gives each byte of `text` its role.
pub fn classify(text: &[u8], cursor: Option<usize>, facts: &Facts) -> Vec<Cell> {
    let mut sc = Scan {
        s: text,
        cls: vec![Cell::default(); text.len()],
        facts,
        assigned: Vec::new(),
        functions: Vec::new(),
        aliases: Vec::new(),
        new_aliases: Vec::new(),
        alias_args: false,
        precommand_name: b"",
        option_arg: false,
        depth: 0,
        brace_bodies: Vec::new(),
        nested: 0,
        cursor,
        heredocs: Vec::new(),
        in_backquote: false,
        piped: false,
        mapfile: None,
    };
    let mut i = 0;
    while i < text.len() {
        // Stray closing parentheses and backquotes.
        i = sc.list(i, None);
        if i < text.len() {
            sc.paint(i, i + 1, role::OP);
            i += 1;
        }
    }
    sc.cls
}

/// Where the first syntax error in `text` is, if it has one, from a dry
/// parse of `text` and the newline that entering it adds. Nothing runs,
/// so aliases defined in `text` are not used (the shell doesn't use them
/// before the next line either). Incomplete text has no error.
pub fn syntax_error(
    text: &[u8],
    aliases: &Rc<AliasMap>,
    bareglobqual: bool,
    repeat: bool,
    fd_vars: bool,
) -> Option<Range<usize>> {
    let mut src = Vec::with_capacity(text.len() + 1);
    src.extend_from_slice(text);
    src.push(b'\n');
    let mut p = Parser::new(src, 1, false);
    p.bareglobqual = bareglobqual;
    p.repeat = repeat;
    p.fd_vars = fd_vars;
    loop {
        match p.parse_next(aliases) {
            Ok(Some(_)) => {}
            Ok(None) => return None,
            Err(e) if e.incomplete => return None,
            Err(_) => return Some(p.error_span()),
        }
    }
}

/// Where the `error` modifier starts in `text` for the syntax error at
/// `span`, if the error is marked with the cursor at `cursor`. An error in
/// a word that ends at the cursor is not marked, since the word may still
/// be being typed (`do` in `docker`), nor is one at the end of the text
/// while the cursor is there (`ls >` before the file name is typed): for
/// an error at the end, the operators before it are marked.
pub fn error_start(text: &[u8], span: Range<usize>, cursor: Option<usize>) -> Option<usize> {
    let end = text.len()
        - text
            .iter()
            .rev()
            .take_while(|&&c| matches!(c, b' ' | b'\t' | b'\n'))
            .count();
    if span.start >= end {
        if cursor.is_some_and(|c| c >= end) || end == 0 {
            return None;
        }
        let ops = text[..end].iter().rev().take_while(|c| b"<>&|;!()".contains(c)).count();
        let mut start = end - ops.max(1);
        while start > 0 && text[start] & 0xc0 == 0x80 {
            start -= 1;
        }
        return Some(start);
    }
    (cursor != Some(span.end)).then_some(span.start)
}

/// Adds SGR sequences to `line` for the cells `cls`, changing colour only
/// at character boundaries.
pub fn render(line: &[u8], cls: &[Cell], colors: &Colors) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len() + 32);
    let mut cur: Cow<[u8]> = Cow::Borrowed(b"");
    let mut last = None;
    for (&b, &c) in line.iter().zip(cls) {
        if b & 0xc0 != 0x80 && last != Some(c) {
            last = Some(c);
            let want = colors.cell(c);
            if want != cur {
                if !cur.is_empty() {
                    out.extend_from_slice(b"\x1b[0m");
                }
                if !want.is_empty() {
                    out.extend_from_slice(b"\x1b[");
                    out.extend_from_slice(&want);
                    out.push(b'm');
                }
                cur = want;
            }
        }
        out.push(b);
    }
    if !cur.is_empty() {
        out.extend_from_slice(b"\x1b[0m");
    }
    out
}

impl ShellHelper {
    /// What the command `name` is, in the order the shell looks it up.
    pub(super) fn command_kind(&self, name: &[u8]) -> CommandKind {
        if self.names.history_expand && (name.contains(&b'!') || name.starts_with(b"^")) {
            return CommandKind::History;
        }
        if let Some(&k) = self.highlight.known.borrow().get(name) {
            return k;
        }
        // Not if an answer from the server is still to come.
        let mut sure = true;
        let k = if name.contains(&b'/') {
            let found = match (name.strip_prefix(b"~/"), &self.names.home) {
                (Some(rest), Some(home)) => self.fs_bool(Query::Executable, &[&home[..], b"/", rest].concat()),
                _ => self.fs_bool(Query::Executable, name),
            };
            sure = found.is_some();
            found.unwrap_or(false).then_some(CommandKind::External)
        } else if self.names.aliases.contains(name) || self.names.aliases.for_suffix(name).is_some() {
            Some(CommandKind::Alias)
        } else if crate::builtins::lookup(name).is_some_and(|(_, special)| special) {
            Some(CommandKind::Builtin)
        } else if self.names.functions.iter().any(|c| c == name) {
            Some(CommandKind::Function)
        } else if crate::builtins::names().any(|b| b == name) || self.names.builtins.iter().any(|c| c == name) {
            Some(CommandKind::Builtin)
        } else {
            let found = match &self.names.commands {
                Some(c) => c.binary_search_by(|c| c[..].cmp(name)).is_ok(),
                None => crate::path::search(&self.names.path, name).is_some_and(|(_, _, exec)| exec),
            };
            found.then_some(CommandKind::External)
        };
        let k = match k {
            Some(k) => k,
            None if self.names.autocd => match self.is_autocd_dir(name) {
                Some(true) => CommandKind::Directory,
                Some(false) => CommandKind::Unknown,
                None => {
                    sure = false;
                    CommandKind::Unknown
                }
            },
            None => CommandKind::Unknown,
        };
        if sure {
            self.highlight.known.borrow_mut().insert(name.to_vec(), k);
        }
        k
    }
}

impl ShellHelper {
    /// Whether `name` is a directory that `setopt cd.auto` changes to (see
    /// `Shell::autocd_target`).
    /// None if an answer from the server is still to come.
    fn is_autocd_dir(&self, name: &[u8]) -> Option<bool> {
        let name = match (name.strip_prefix(b"~/"), &self.names.home) {
            (Some(rest), Some(home)) => [&home[..], b"/", rest].concat(),
            _ => name.to_vec(),
        };
        if self.fs_bool(Query::Dir, &name)? {
            return Some(true);
        }
        let dotted = name == b"." || name == b".." || name.starts_with(b"./") || name.starts_with(b"../");
        if dotted || name.starts_with(b"/") {
            return Some(false);
        }
        for p in self.names.cdpath.split(|&c| c == b':').filter(|p| !p.is_empty()) {
            if self.fs_bool(Query::Dir, &[p, b"/", &name].concat())? {
                return Some(true);
            }
        }
        Some(false)
    }
}

impl ShellHelper {
    /// The syntax error in `text`, if any, remembered for the last text
    /// (moving the cursor redraws the same text).
    fn error(&self, text: &[u8]) -> Option<Range<usize>> {
        if text.len() > MAX_PARSE {
            return None;
        }
        let mut parsed = self.highlight.parsed.borrow_mut();
        if parsed.0 != text {
            *parsed = (
                text.to_vec(),
                syntax_error(
                    text,
                    &self.names.aliases,
                    self.names.bareglobqual,
                    self.names.repeat,
                    self.names.fd_vars,
                ),
            );
        }
        parsed.1.clone()
    }
}

impl ShellHelper {
    /// The path modifiers of a word that names `path`: `path` if it
    /// exists, else `path.prefix` if the cursor is on it and it begins a
    /// name in its directory. What is looked up is kept until the next
    /// prompt; past the redraw's budget, nothing is marked.
    fn path_mods(&self, path: &[u8], at_cursor: bool) -> u8 {
        let st = &self.highlight;
        let cached = st.paths.borrow().get(path).copied();
        let exists = match cached {
            Some(e) => e,
            None if self.spend() => {
                let Some(e) = self.fs_bool(Query::Exists, path) else {
                    return 0;
                };
                st.paths.borrow_mut().insert(path.to_vec(), e);
                e
            }
            None => return 0,
        };
        if exists {
            return PATH;
        }
        if !at_cursor {
            return 0;
        }
        let (dir, base) = match path.iter().rposition(|&c| c == b'/') {
            Some(0) => (&b"/"[..], &path[1..]),
            Some(i) => (&path[..i], &path[i + 1..]),
            None => (&b"."[..], path),
        };
        if base.is_empty() {
            return 0;
        }
        let mut dirs = st.dirs.borrow_mut();
        if !dirs.contains_key(dir) {
            if !self.spend() {
                return 0;
            }
            let Some(Found::Names(names)) = self.ask_fs(Query::List, dir) else {
                return 0;
            };
            let names = names.map(|mut n| {
                n.sort_unstable();
                n
            });
            dirs.insert(dir.to_vec(), names);
        }
        let Some(Some(names)) = dirs.get(dir) else { return 0 };
        let i = names.partition_point(|n| &n[..] < base);
        match names.get(i).is_some_and(|n| n.starts_with(base)) {
            true => PATH_PREFIX,
            false => 0,
        }
    }

    /// Takes one lookup from the redraw's budget, if any is left.
    fn spend(&self) -> bool {
        let left = self.highlight.budget.get();
        self.highlight.budget.set(left.saturating_sub(1));
        left > 0
    }
}

impl Highlighter for ShellHelper {
    /// The line in colour, followed by the right prompt if it fits.
    fn highlight<'l>(&self, line: &'l str, pos: usize) -> Cow<'l, str> {
        let mut out = self.colored(line, pos);
        if let Some(right) = self.right.draw(&self.prompt, line) {
            out.to_mut().push_str(&right);
        }
        out
    }

    /// Every change repaints, including cursor moves, since the word under
    /// the cursor is coloured differently, and the right prompt may have
    /// to go or come back. Notes whether the line is being accepted (the
    /// last refresh, without the hint), and drops the autosuggestion when
    /// it isn't drawn.
    fn highlight_char(&self, _line: &str, _pos: usize, kind: CmdKind) -> bool {
        self.right.accepting.set(kind == CmdKind::ForcedRefresh);
        if kind == CmdKind::ForcedRefresh {
            // (Drawn without the hint, so without the menu.)
            self.menu_rows.set(0);
        }
        if kind != CmdKind::Other {
            self.right.hint.set(0);
        }
        self.highlight.on || self.right.is_set()
    }
}

/// Maximum combined line + PS2-context size (32 KiB) that syntax highlighting
/// runs on; larger pasted lines are returned uncoloured so editing stays
/// responsive on every keystroke.
const MAX_HIGHLIGHT_LEN: usize = 32 * 1024;

impl ShellHelper {
    fn colored<'l>(&self, line: &'l str, pos: usize) -> Cow<'l, str> {
        if !self.highlight.on || self.highlight.context.len().saturating_add(line.len()) > MAX_HIGHLIGHT_LEN {
            return Cow::Borrowed(line);
        }
        let colors = &self.highlight.colors;
        let context = &self.highlight.context;
        let text = [&context[..], line.as_bytes()].concat();
        let path = |p: &[u8], at_cursor| self.path_mods(p, at_cursor);
        let facts = Facts {
            command: &|name| self.command_kind(name),
            var: &|name| self.names.vars.get(name).copied(),
            braces: self.names.braces,
            repeat: self.names.repeat,
            fd_vars: self.names.fd_vars,
            glob: self.names.glob,
            path: self.names.paths.then_some(&path as &PathCheck),
            home: self.names.home.as_deref(),
        };
        self.highlight.budget.set(PATH_BUDGET);
        let cursor = context.len() + pos;
        let mut cls = classify(&text, Some(cursor), &facts);
        if let Some(start) = self
            .error(&text)
            .and_then(|span| error_start(&text, span, Some(cursor)))
        {
            for c in &mut cls[start.max(context.len())..] {
                c.mods |= ERROR;
            }
        }
        String::from_utf8(render(line.as_bytes(), &cls[context.len()..], colors))
            .map_or(Cow::Borrowed(line), Cow::Owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(n: &[u8]) -> CommandKind {
        match n {
            b"echo" | b"cd" | b":" | b"mapfile" | b"readarray" | b"builtin" | b"command" => CommandKind::Builtin,
            b"cat" | b"ls" | b"sudo" => CommandKind::External,
            b"f" => CommandKind::Function,
            b"ll" => CommandKind::Alias,
            _ => CommandKind::Unknown,
        }
    }

    /// Variables starting with `UN` are unset, `RO` read-only, `ARR` arrays
    /// and `EX` exported.
    fn fake_var(n: &[u8]) -> Option<VarKind> {
        match n {
            [b'U', b'N', ..] => None,
            [b'R', b'O', ..] => Some(VarKind::Readonly),
            [b'A', b'R', b'R', ..] => Some(VarKind::Array),
            [b'E', b'X', ..] => Some(VarKind::Exported),
            _ => Some(VarKind::Plain),
        }
    }

    fn cells(text: &str, cursor: Option<usize>) -> Vec<Cell> {
        let facts = Facts {
            command: &known,
            var: &fake_var,
            braces: true,
            repeat: true,
            fd_vars: true,
            glob: true,
            path: None,
            home: None,
        };
        classify(text.as_bytes(), cursor, &facts)
    }

    /// One letter per byte, by the top-level role: `k`eyword, `c`ommand
    /// (`u` if unknown), `s`tring, `v`ar (`x` if unset), `$` substitution,
    /// `g` expansion, `o`perator, `r`edirection, `#` comment, `a`ssignment,
    /// `.` an argument or nothing.
    fn classes(text: &str) -> String {
        classes_at(text, None)
    }

    fn classes_at(text: &str, cursor: Option<usize>) -> String {
        (cells(text, cursor).into_iter())
            .map(|c| match c.role {
                role::UNKNOWN => 'u',
                role::UNSET => 'x',
                r => match r.index().map(|i| ROLES[i].split('.').next().unwrap_or_default()) {
                    None | Some("arg") => '.',
                    Some("keyword") => 'k',
                    Some("command") => 'c',
                    Some("string") => 's',
                    Some("var") => 'v',
                    Some("subst") => '$',
                    Some("expand") => 'g',
                    Some("op") => 'o',
                    Some("redir") => 'r',
                    Some("comment") => '#',
                    Some("assign") => 'a',
                    Some(r) => unreachable!("{r}"),
                },
            })
            .collect()
    }

    /// The runs of bytes with a role, as `text:role`.
    fn roles(text: &str) -> String {
        let cls = cells(text, None);
        let mut out = Vec::new();
        let mut i = 0;
        while i < cls.len() {
            let e = i + cls[i..].iter().take_while(|c| **c == cls[i]).count();
            if let Some(r) = cls[i].role.index() {
                out.push(format!("{}:{}", &text[i..e], ROLES[r]));
            }
            i = e;
        }
        out.join(" ")
    }

    #[test]
    fn commands_and_keywords() {
        assert_eq!(classes("if echo if; then nope; fi"), "kk.cccc...o.kkkk.uuuuo.kk");
        assert_eq!(classes("x=1 echo"), "aa1.cccc".replace('1', "."));
        assert_eq!(classes("sudo -E ls"), "cccc....cc");
        assert_eq!(classes("echo a | cat && ls"), "cccc...o.ccc.oo.cc");
        assert_eq!(classes("f() { ls; }"), "coo.k.cco.k");
        assert_eq!(classes("function a-b c { ls; }"), "kkkkkkkk.ccc.c.k.cco.k");
        assert_eq!(classes("function f()\n{ nope; }"), "kkkkkkkk.coo.k.uuuuo.k");
        assert_eq!(
            classes("[[ -f a && ( b<c || 1 -lt 2 ) ]] >x && ls"),
            "kk......oo.o..o..oo.........o.kk.r..oo.cc"
        );
        assert_eq!(classes("[[ $x = \"y\" ]]"), "kk.vv...sss.kk");
        assert_eq!(classes("echo [[ ]]"), "cccc......");
        assert_eq!(classes("! ls"), "k.cc");
        assert_eq!(classes("(ls)"), "occo");
        assert_eq!(classes("e\"ch\"o"), "cssssc");
        assert_eq!(classes("'sudo' ls"), "ssssss.cc");
        assert_eq!(
            classes("__luish_cache env=(A) { ls; }"),
            "kkkkkkkkkkkkk.aaaao.o.k.cco.k"
        );
        assert_eq!(
            classes("__luish_cache files=($x)\n{ nope; }"),
            "kkkkkkkkkkkkk.aaaaaaovvo.k.uuuuo.k"
        );
    }

    #[test]
    fn for_and_case() {
        assert_eq!(classes("for i in a; do ls; done"), "kkk...kk..o.kk.cco.kkkk");
        assert_eq!(classes("for i do ls; done"), "kkk...kk.cco.kkkk");
        assert_eq!(
            classes("for ((i=0; i<$n; i++)); do ls; done"),
            "kkk.$$$$$$$$$$$$$$$$$$o.kk.cco.kkkk"
        );
        assert_eq!(classes("for ((;;)) { ls; }; ls"), "kkk.$$$$$$.k.cco.ko.cc");
        assert_eq!(
            classes("case $x in a|b) ls;; (c) echo;; esac"),
            "kkkk.vv.kk..o.o.ccoo.o.o.ccccoo.kkkk"
        );
    }

    /// With `setopt syntax.repeat` (on in these tests), `repeat` is a
    /// keyword, its count is not a command, and `do` or `{` opens the body.
    #[test]
    fn repeat_loop() {
        assert_eq!(classes("repeat 3; do ls; done"), "kkkkkk..o.kk.cco.kkkk");
        assert_eq!(classes("repeat $n { ls }"), "kkkkkk.vv.k.cc.k");
        assert_eq!(classes("repeat 1 { { ls } }"), "kkkkkk...k.k.cc.k.k");
        assert_eq!(classes("repeat 1 { ls \"}\" }"), "kkkkkk...k.cc.sss.k");
        assert_eq!(classes("echo repeat"), "cccc.......");
        // Outside a `repeat { ... }` body, a `}` is an ordinary word.
        assert_eq!(classes("echo }"), "cccc..");
    }

    #[test]
    fn quotes_and_expansions() {
        assert_eq!(classes("echo 'a $b' \"c $d\""), "cccc.ssssss.sssvvs");
        assert_eq!(classes("echo ${a:-x} $1 $$ $((1+2))"), "cccc.vvvvvvv.vv.vv.$$$$$$$$");
        assert_eq!(classes("echo $(ls -l) `nope`"), "cccc.$$cc...$.$uuuu$");
        assert_eq!(classes("echo \"$(ls \")\")\""), "cccc.s$$cc.sss$s");
        assert_eq!(classes("echo a\\ b $"), "cccc..ss...");
        assert_eq!(classes("echo x # c"), "cccc...###");
        assert_eq!(classes("echo x#y"), "cccc....");
    }

    #[test]
    fn unset_variables() {
        assert_eq!(
            classes("echo $UNX ${UNX} $x ${UNX:-a} $1"),
            "cccc.xxxx.xxxxxx.vv.vvvvvvvvv.vv"
        );
        assert_eq!(classes("echo \"$UNX\" ${#UNX}"), "cccc.sxxxxs.vvvvvvv");
        // An unfinished `${` goes to the end.
        assert_eq!(roles("echo ${ARR[1 x"), "echo:command.builtin ${ARR[1 x:var.array");
        assert_eq!(roles("echo ${"), "echo:command.builtin ${:var");
        // Unless assigned earlier in the text.
        assert_eq!(classes("echo $UNX; UNX=1"), "cccc.xxxxo.aaaa.");
        assert_eq!(classes("UNX=1; echo $UNX"), "aaaa.o.cccc.vvvv");
        assert_eq!(classes("echo UNX=1; echo $UNX"), "cccc......o.cccc.vvvv");
        assert_eq!(
            classes("for UNX in a; do echo $UNX; done"),
            "kkk.....kk..o.kk.cccc.vvvvo.kkkk"
        );
        // Arrays: the elements are arguments.
        assert_eq!(
            classes("a=(x \"y\" $x) b+=(1) c[1]=2 d[2]+=3; echo; sudo e=(ls #c\n)"),
            "aao..sss.vvo.aaao.o.aaaaa..aaaaaa.o.cccco.cccc.aao...##.o"
        );
        // Nor while the cursor is on it.
        assert_eq!(classes_at("echo $UN", Some(8)), "cccc.vvv");
        assert_eq!(classes_at("echo $UN ", Some(9)), "cccc.xxx.");
    }

    #[test]
    fn redirections() {
        assert_eq!(classes("ls 2>&1 >out <in"), "cc.rrrr.r....r..");
        assert_eq!(classes(">x ls"), "r..cc");
        assert_eq!(classes("cat <<EOF\nif\nEOF\nls"), "ccc.rr....sssrrr.cc");
        assert_eq!(classes("cat <<-E; ls\n\tE\n"), "ccc.rrr.o.cc.rr.");
        assert_eq!(classes("cat <<< x; ls"), "ccc.rrr..o.cc");
        // `{name}>` with `setopt syntax.fd_vars` (on in these tests), which
        // assigns the name.
        assert_eq!(classes("exec {fd}>out; echo $fd"), "uuuu.rrrrr...o.cccc.vvv");
        assert_eq!(
            roles("ls {fd}<&-"),
            "ls:command.external {fd}:redir.fd <&:redir -:redir.fd"
        );
        assert_eq!(classes("echo {1}>x {a}>(ls)"), "cccc....r.....$$cc$");
    }

    #[test]
    fn nesting_and_continuation() {
        assert_eq!(
            classes("echo $(case a in a) ls;; esac)"),
            "cccc.$$kkkk...kk..o.ccoo.kkkk$"
        );
        assert_eq!(classes("x=$(ls) cat"), "aa$$cc$.ccc");
        assert_eq!(classes("echo 'a\nb' ls"), "cccc.sssss...");
        // The last line of a command continued from earlier lines.
        assert_eq!(classes("echo 'a\nb' nope"), "cccc.sssss.....");
        assert_eq!(classes("if ls\nthen nope"), "kk.cc.kkkk.uuuu");
        assert_eq!(classes("ec\\\nho"), "cccccc");
    }

    #[test]
    fn word_being_typed() {
        // Not unknown while the cursor is on it (it may be unfinished).
        assert_eq!(classes_at("ech", Some(3)), "...");
        assert_eq!(classes_at("ech", Some(0)), "...");
        assert_eq!(classes_at("ech ", Some(4)), "uuu.");
        assert_eq!(classes_at("nope; ec", Some(2)), "....o.uu");
        assert_eq!(classes_at("nope; ec", Some(8)), "uuuuo...");
        // Known commands are coloured as they are.
        assert_eq!(classes_at("ls", Some(2)), "cc");
    }

    #[test]
    fn command_roles() {
        assert_eq!(
            roles("sudo -E ls --all -"),
            "sudo:command.precommand -E:arg.option ls:command.external --all:arg.option -:arg"
        );
        // The argument of an option (`exec -a NAME`, `sudo -u USER`) is not the command.
        assert_eq!(
            roles("sudo -Eu ls ls -u x"),
            "sudo:command.precommand -Eu:arg.option ls:arg ls:command.external -u:arg.option x:arg"
        );
        assert_eq!(
            roles("sudo -uls ls; sudo -u"),
            "sudo:command.precommand -uls:arg.option ls:command.external ;:op.control sudo:command.precommand \
-u:arg.option"
        );
        assert_eq!(
            roles("f; ll; cd x"),
            "f:command.function ;:op.control ll:command.alias ;:op.control cd:command.builtin x:arg"
        );
        assert_eq!(
            roles("g() { f; }; function h { f; }"),
            "g:command.function ():op {:keyword f:command.function ;:op.control }:keyword ;:op.control \
             function:keyword h:command.function {:keyword f:command.function ;:op.control }:keyword"
        );
        assert_eq!(
            roles("a | b || c && d; e & f"),
            "a:command.unknown |:op.pipe b:command.unknown ||:op.control c:command.unknown &&:op.control \
             d:command.unknown ;:op.control e:command.unknown &:op.control f:command.function"
        );
        assert_eq!(roles("f |& ls"), "f:command.function |&:op.pipe ls:command.external");
        assert_eq!(
            roles("f &| ls &! f"),
            "f:command.function &|:op.control ls:command.external &!:op.control f:command.function"
        );
        assert_eq!(
            roles("case x in a) ;& b) ;;& c) ;| d) ;; esac"),
            "case:keyword in:keyword ):op ;&:op ):op ;;&:op ):op ;|:op ):op ;;:op esac:keyword"
        );
        assert_eq!(
            roles("case x in a*|[b]) ;; esac"),
            "case:keyword in:keyword *:expand.glob |:op [b]:expand.glob ):op ;;:op esac:keyword"
        );
        assert_eq!(
            roles("f 2>&1 >&- 3<x"),
            "f:command.function 2:redir.fd >&:redir 1:redir.fd >&:redir -:redir.fd 3:redir.fd <:redir"
        );
    }

    #[test]
    fn string_and_var_roles() {
        assert_eq!(
            roles("echo 'a' \"b\\$c\\d\" \\e $'x'"),
            "echo:command.builtin 'a':string.single \"b:string.double \\$:string.escape c\\d\":string.double \
             \\e:string.escape $:arg 'x':string.single"
        );
        assert_eq!(
            roles("cat <<E\n$x\nE\n"),
            "cat:command.external <<:redir $x\n:string.heredoc E:redir"
        );
        assert_eq!(
            roles("echo $1 $? ${#} ${10} ${x:-1} $((1+$x))"),
            "echo:command.builtin $1:var.special $?:var.special ${#}:var.special ${10}:var.special ${x:-1}:var \
             $((1+$x)):subst.arith"
        );
        assert_eq!(
            roles("echo $(ls) `ls` <(ls) --in=>(cat)"),
            "echo:command.builtin $(:subst.command ls:command.external ):subst.command `:subst.command \
             ls:command.external `:subst.command <(:subst.process ls:command.external ):subst.process \
             --in=:arg.option >(:subst.process cat:command.external ):subst.process"
        );
        // The `}` of `${ ...; }` only where a command can start.
        assert_eq!(
            roles("echo ${ ls }; } \"${|ls;}\""),
            "echo:command.builtin ${ :subst.command ls:command.external  }:arg ;:op.control  :arg }:subst.command \
             \":string.double ${|:subst.command ls:command.external ;:op.control }:subst.command \":string.double"
        );
        // `2<(` is a word, not a redirection of fd 2.
        assert_eq!(classes("cat < <(ls) 2<(ls)"), "ccc.r.$$cc$..$$cc$");
        assert_eq!(
            roles("cat =(ls)"),
            "cat:command.external =(:subst.process ls:command.external ):subst.process"
        );
    }

    #[test]
    fn var_roles() {
        assert_eq!(
            roles("echo $EXA ${RO} \"$ARR\" ${ARR[1]} ${#ARR[@]} ${EXA:-x} ${UNX:-x} $x"),
            "echo:command.builtin $EXA:var.exported ${RO}:var.readonly \":string.double $ARR:var.array \":string.double \
             ${ARR[1]}:var.array ${#ARR[@]}:var.array ${EXA:-x}:var.exported ${UNX:-x}:var $x:var"
        );
        // Assigned earlier: set, but its kind isn't known.
        assert_eq!(
            roles("UNX=1; echo $UNX"),
            "UNX=:assign ;:op.control echo:command.builtin $UNX:var"
        );
    }

    #[test]
    fn defined_on_the_line() {
        // Functions defined earlier in the text are known.
        assert_eq!(
            roles("nf; nf() { ls; }; nf; function g2 { :; }\ng2"),
            "nf:command.unknown ;:op.control nf:command.function ():op {:keyword ls:command.external ;:op.control \
             }:keyword ;:op.control nf:command.function ;:op.control function:keyword g2:command.function \
             {:keyword ::command.builtin ;:op.control }:keyword g2:command.function"
        );
        // Also in place of an external command, but not of a built-in.
        assert!(roles("ls() { :; }; ls").ends_with("ls:command.function"));
        assert!(roles("echo() { :; }; echo").ends_with("echo:command.builtin"));
        // Not those defined in a subshell.
        assert!(roles("(nf() { :; }); nf").ends_with("nf:command.unknown"));
        assert!(roles("echo $(nf() { :; }); nf").ends_with("nf:command.unknown"));
        // An alias takes effect from the next complete command, as in the
        // shell: not on the line that defines it, nor inside a compound
        // command.
        assert!(roles("alias na='ls -l' nb=x; na").ends_with("na:command.unknown"));
        assert!(roles("alias na='ls -l' nb=x\nna; nb").ends_with("na:command.alias ;:op.control nb:command.alias"));
        assert!(roles("{ alias na=ls\nna\n}\nna").ends_with("na:command.unknown }:keyword na:command.alias"));
        assert!(roles("alias -g na=ls\nna").ends_with("na:command.unknown"));
        assert!(roles("(alias na=ls)\nna").ends_with("na:command.unknown"));
        assert!(roles("echo alias na=ls\nna").ends_with("na:command.unknown"));
    }

    #[test]
    fn expansion_roles() {
        assert_eq!(
            roles("ls ~ ~u/x a~ '~' x=~/a:~/b; y=~/a:~/b"),
            "ls:command.external ~:expand.tilde ~u:expand.tilde /x:arg a~:arg '~':string.single x=~/a:~/b:arg \
             ;:op.control y=:assign ~:expand.tilde ~:expand.tilde"
        );
        assert_eq!(
            roles("echo {a,b} {1..3} x{a,{b,c}}y {} {a} '{a,b}' \\{a,b}"),
            "echo:command.builtin {:expand.brace a:arg ,:expand.brace b:arg }:expand.brace {:expand.brace 1:arg \
             ..:expand.brace 3:arg }:expand.brace x:arg {:expand.brace a:arg ,{:expand.brace b:arg ,:expand.brace \
             c:arg }}:expand.brace y:arg {}:arg {a}:arg '{a,b}':string.single \\{:string.escape a,b}:arg"
        );
        assert_eq!(
            roles("ls *.c a?b [!a]x [] \"*\" \\* $x*"),
            "ls:command.external *:expand.glob .c:arg a:arg ?:expand.glob b:arg [!a]:expand.glob x:arg []:arg \
             \"*\":string.double \\*:string.escape $x:var *:expand.glob"
        );
        assert_eq!(roles("a=(*.c -x)"), "a=:assign (:op *:expand.glob .c:arg -x:arg ):op");
        // Without `expand.braces`, and with `set -f`.
        let facts = Facts {
            command: &known,
            var: &|_| Some(VarKind::Plain),
            braces: false,
            repeat: false,
            fd_vars: false,
            glob: false,
            path: None,
            home: None,
        };
        let cls = classify(b"ls {a,b}* ~", None, &facts);
        assert!(cls[3..9].iter().all(|c| c.role == role::ARG));
        assert_eq!(cls[10].role, role::TILDE);
    }

    /// One letter per byte for the path modifiers (`p` path, `q` prefix),
    /// with the files `a.txt`, `my file`, `dir/f` and `/home/u/x`.
    fn paths_at(text: &str, cursor: Option<usize>) -> String {
        const FILES: [&[u8]; 4] = [b"a.txt", b"my file", b"dir/f", b"/home/u/x"];
        let path = |p: &[u8], at_cursor: bool| {
            if FILES.contains(&p) || p.strip_suffix(b"/").unwrap_or(p) == b"dir" {
                PATH
            } else if at_cursor && FILES.iter().any(|f| f.starts_with(p)) {
                PATH_PREFIX
            } else {
                0
            }
        };
        let facts = Facts {
            command: &known,
            var: &fake_var,
            braces: true,
            repeat: true,
            fd_vars: true,
            glob: true,
            path: Some(&path),
            home: Some(b"/home/u"),
        };
        (classify(text.as_bytes(), cursor, &facts).iter())
            .map(|c| match c.mods {
                0 => '.',
                PATH => 'p',
                PATH_PREFIX => 'q',
                m => unreachable!("{m}"),
            })
            .collect()
    }

    #[test]
    fn path_words() {
        assert_eq!(paths_at("cat a.txt b.txt dir", None), "....ppppp.......ppp");
        // Quoted, and with a leading `~`.
        assert_eq!(
            paths_at("cat 'a.txt' \"my\"\\ file ~/x ~u/x", None),
            "....ppppppp.pppppppppp.ppp....."
        );
        // Not with other expansions, nor options, command names or
        // assignments.
        assert_eq!(
            paths_at("cat $x a*.txt {a,b} -a.txt", None),
            ".........................."
        );
        assert_eq!(
            paths_at("a.txt x=a.txt; x=a.txt cat", None),
            ".........................."
        );
        // Redirection targets, but not fds or here-document delimiters,
        // and array elements.
        assert_eq!(
            paths_at("cat <a.txt >~/x 2>&1 <<a.txt; y=(a.txt)", None),
            ".....ppppp..ppp..................ppppp."
        );
        // A prefix of a name, only while the cursor is on it.
        assert_eq!(paths_at("cat a. dir/", Some(6)), "....qq.pppp");
        assert_eq!(paths_at("cat a. dir/", Some(0)), ".......pppp");
        assert_eq!(paths_at("cat ~/x di", Some(10)), "....ppp.qq");
    }

    #[test]
    fn path_lookups() {
        let dir = std::env::temp_dir().join(format!("luish-paths-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), "").unwrap();
        let d = dir.to_str().unwrap();
        let h = ShellHelper::default();
        let look = |p: String, at| {
            h.highlight.budget.set(PATH_BUDGET);
            h.path_mods(p.as_bytes(), at)
        };
        assert_eq!(look(format!("{d}/sub/file"), false), PATH);
        assert_eq!(look(format!("{d}/sub/"), false), PATH);
        assert_eq!(look(format!("{d}/sub/fi"), true), PATH_PREFIX);
        assert_eq!(look(format!("{d}/sub/fi"), false), 0);
        assert_eq!(look(format!("{d}/sub/x"), true), 0);
        assert_eq!(look(format!("{d}/nosuch/x"), true), 0);
        assert_eq!(look(format!("{d}/sub/file/"), true), 0);
        // Looked up once until the next prompt.
        std::fs::remove_file(dir.join("sub/file")).unwrap();
        assert_eq!(look(format!("{d}/sub/file"), false), PATH);
        assert_eq!(look(format!("{d}/sub/f"), true), PATH_PREFIX);
        // Past the budget, nothing is marked.
        h.highlight.budget.set(1);
        assert_eq!(h.path_mods(format!("{d}/sub").as_bytes(), false), PATH);
        assert_eq!(h.path_mods(format!("{d}/sub/file").as_bytes(), false), PATH);
        assert_eq!(h.path_mods(b"/", false), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Where the `error` modifier starts in `text`, with no aliases and
    /// the cursor at `cursor`.
    fn error_at(text: &str, cursor: Option<usize>) -> Option<usize> {
        let span = syntax_error(text.as_bytes(), &crate::lexer::no_aliases(), false, false, false)?;
        error_start(text.as_bytes(), span, cursor)
    }

    #[test]
    fn syntax_errors() {
        for (text, at) in [
            ("echo a; then", Some(8)),
            ("echo )", Some(5)),
            ("echo a\nfi\n", Some(7)),
            ("if true; then fi", Some(14)),
            ("for 1 in a; do :; done", Some(4)),
            ("case x in a) esac; esac", Some(19)),
            ("echo `)` ok", Some(5)),
            ("echo $(fi) ok", Some(7)),
            ("echo > ; ls", Some(7)),
            ("echo >", Some(5)),
            ("echo 2>&  ", Some(6)),
            ("é )", Some(3)),
            // Incomplete
            ("", None),
            ("if true; then", None),
            ("echo \"a", None),
            ("echo $(ls", None),
            ("cat <<E\nbody", None),
            ("echo a |", None),
            ("echo a \\", None),
            ("f()", None),
            // Valid
            ("echo a; echo b\necho c", None),
            ("case x in a) echo;; esac", None),
        ] {
            assert_eq!(error_at(text, None), at, "{text:?}");
        }
    }

    #[test]
    fn syntax_errors_at_the_cursor() {
        // The word being typed.
        assert_eq!(error_at("do", Some(2)), None);
        assert_eq!(error_at("do ", Some(3)), Some(0));
        assert_eq!(error_at("do ", Some(1)), Some(0));
        assert_eq!(error_at("echo; then", Some(10)), None);
        // An error at the end while the cursor is there.
        assert_eq!(error_at("echo >", Some(6)), None);
        assert_eq!(error_at("echo >  ", Some(8)), None);
        assert_eq!(error_at("echo >", Some(2)), Some(5));
        assert_eq!(error_at("echo >>", Some(0)), Some(5));
        // Aliases are expanded.
        let mut aliases = AliasMap::default();
        aliases.insert(b"ifx".to_vec(), b"if true".to_vec(), false);
        let aliases = Rc::new(aliases);
        assert_eq!(syntax_error(b"ifx; then :; fi", &aliases, false, false, false), None);
        assert_eq!(
            syntax_error(b"ifx; then :; fi; fi", &aliases, false, false, false),
            Some(17..19)
        );
    }

    /// The text with the `warning` modifier, its runs separated by a space.
    fn warned(text: &str) -> String {
        let cls = cells(text, None);
        let runs = cls.chunk_by(|a, b| a.mods == b.mods);
        let mut at = 0;
        let mut out = Vec::new();
        for run in runs {
            if run[0].mods == WARNING {
                out.push(&text[at..at + run.len()]);
            }
            at += run.len();
        }
        out.join(" ")
    }

    #[test]
    fn mapfile_in_a_pipeline() {
        // After a `|`, the array is filled in a subshell, and lost.
        assert_eq!(warned("ls | mapfile a"), "mapfile");
        assert_eq!(warned("ls | mapfile -t -n 3 -u4 a; echo"), "mapfile");
        assert_eq!(warned("ls |& readarray -t a"), "readarray");
        assert_eq!(warned("ls |\n  mapfile"), "mapfile");
        assert_eq!(warned("ls | cat | mapfile a | cat"), "mapfile");
        assert_eq!(warned("ls | X=1 builtin mapfile a"), "mapfile");
        assert_eq!(warned("ls | command mapfile a"), "mapfile");
        assert_eq!(warned("echo $(ls | mapfile a)"), "mapfile");
        assert_eq!(warned("ls | mapfile a; ls | mapfile b"), "mapfile mapfile");
        // Not otherwise.
        assert_eq!(warned("mapfile a < f"), "");
        assert_eq!(warned("ls | cat; mapfile a"), "");
        assert_eq!(warned("ls || mapfile a"), "");
        assert_eq!(warned("ls | cat\nmapfile a"), "");
        assert_eq!(warned("ls | { mapfile a; echo \"${a[@]}\"; }"), "");
        assert_eq!(warned("ls | (mapfile a; echo)"), "");
        assert_eq!(warned("ls | while :; do mapfile a; done"), "");
        assert_eq!(warned("ls | cat $(mapfile a)"), "");
        assert_eq!(warned("ls | $(mapfile a)"), "");
        assert_eq!(warned("ls | echo mapfile"), "");
        assert_eq!(warned("ls | command -v mapfile"), "");
        assert_eq!(warned("ls | sudo mapfile a"), "");
        assert_eq!(warned("case x in a|mapfile) ;; esac"), "");
        // An alias of that name is something else.
        assert_eq!(warned("alias readarray=cat\nls | readarray a"), "");
        // With a callback, it may be run for that.
        assert_eq!(warned("ls | mapfile -C cb a"), "");
        assert_eq!(warned("ls | mapfile -t -c 1 -C cb"), "");
        assert_eq!(warned("ls | mapfile -tC cb"), "");
        assert_eq!(warned("ls | mapfile -n $(echo 3) '-C' cb"), "");
        assert_eq!(warned("ls | mapfile -c1 -Ccb"), "");
        // But not when `C` is an option's argument, or after the options.
        assert_eq!(warned("ls | mapfile -d C a"), "mapfile");
        assert_eq!(warned("ls | mapfile -dC a"), "mapfile");
        assert_eq!(warned("ls | mapfile -t -- -C"), "mapfile");
        assert_eq!(warned("ls | mapfile a -C cb"), "mapfile");
    }

    #[test]
    fn colors() {
        let mut st = crate::style::Styles::default();
        st.set_user("keyword", Style::parse(&["underline"]).unwrap());
        st.set_user("command", Style::parse(&["plain"]).unwrap());
        st.set_user("error", Style::parse(&["bg:red"]).unwrap());
        let r = st.resolver(Some("default-dark"));
        let c = Colors::new(|n| r.get(n));
        assert_eq!(c.sgr(role::KEYWORD), b"4");
        assert_eq!(c.sgr(role::EXTERNAL), b"");
        assert_eq!(c.sgr(role::UNKNOWN), b"1;31");
        assert_eq!(c.sgr(role::FUNCTION), b"1;32");
        assert_eq!(c.sgr(role::SINGLE), b"33");
        assert_eq!(c.sgr(role::SELECTED), b"7");
        assert_eq!(c.sgr(Role::NONE), b"");
        let mut cls = cells("if ls", None);
        assert_eq!(render(b"if ls", &cls, &c), b"\x1b[4mif\x1b[0m ls");
        // Modifiers add to the role's style.
        for c in &mut cls[1..] {
            c.mods = 1;
        }
        assert_eq!(
            render(b"if ls", &cls, &c),
            b"\x1b[4mi\x1b[0m\x1b[4;41mf\x1b[0m\x1b[41m ls\x1b[0m"
        );
        // `warning` is `ui.warn`, unless it is set.
        let cls = cells("ls | mapfile", None);
        assert_eq!(
            render(b"ls | mapfile", &cls, &c),
            b"ls \x1b[1m|\x1b[0m \x1b[33mmapfile\x1b[0m"
        );
    }

    #[test]
    fn skips_huge_lines() {
        let mut h = ShellHelper::default();
        h.highlight.on = true;
        let big = format!("if {}", "a".repeat(MAX_HIGHLIGHT_LEN));
        assert!(matches!(h.colored(&big, 0), Cow::Borrowed(s) if s == big));
    }
}
