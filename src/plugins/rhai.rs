//! The plugin host and the Rhai side of extensions (DEVELOPING.md): one
//! engine, one AST per extension, and the `sh` module through which
//! extensions reach the shell (and the `fs` and `vcs` modules, `fs.rs` and
//! `vcs.rs`).
//!
//! The `sh` functions reach the `Shell` through a pointer that is set for
//! the length of each call into Rhai (`enter`). Calls are re-entrant: a hook
//! can run shell code with `sh::run`, which can call into Rhai again. So no
//! borrow of the host's `RefCell`s is held across a call into Rhai.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rhai::{AST, Dynamic, Engine, EvalAltResult, FnPtr, Module, ModuleResolver, Position, Scope, Shared};

use super::bytes::{to_bytes, to_str};
use super::capture_cache::{self, CaptureCache};
use super::value_cache::{self, ValueCache};
use super::{HookArg, HookKind, Loading, OptValue, PluginOptions};
use crate::expand::{pattern::Pattern, split::XChar};
use crate::interactive::{Candidate, CandidateKind, Completion, DEFAULT_COMPLETER, Suffix, keys::Edit};
use crate::prompt::Prompt;
use crate::shell::{ExecResult, Flow, Shell};
use crate::vars::{Assoc, Value};
use crate::{signals, sys};

pub(super) type RhaiResult<T> = Result<T, Box<EvalAltResult>>;

struct Plugin {
    id: u32,
    name: Vec<u8>,
    /// The Rhai file as given, for messages.
    path: Vec<u8>,
    /// The absolute path of the plugin (its file or directory), to load it
    /// again.
    abs: Vec<u8>,
    /// The plugin's directory (absolute), for `import` and `plugin_dir`.
    dir: Vec<u8>,
    /// The plugin's extension. `None` for a plugin without one (a
    /// directory with only shell files).
    ast: Option<Rc<AST>>,
    /// The plugin's `prompt-vars.lsh` (absolute), run before each prompt.
    prompt_vars: Option<Vec<u8>>,
    /// The code of a plugin loaded with `plugin load -c`, which has no
    /// file (its `abs` is empty).
    code: Option<Rc<str>>,
    /// Its options (`sh::plugin_options()`).
    options: PluginOptions,
}

/// A function registered by an extension.
#[derive(Clone)]
struct Callback {
    plugin: u32,
    f: FnPtr,
    ast: Rc<AST>,
    path: Rc<[u8]>,
    /// Whether the function takes an argument beyond its curried ones:
    /// a `prompt-rewrite` hook that does is given the previous prompt.
    takes_arg: bool,
}

/// What `plugin run` runs.
pub enum Script<'a> {
    /// A Rhai file, as given (for messages) and absolute.
    File { path: &'a [u8], abs: &'a [u8] },
    /// The code of `-c`.
    Code(&'a [u8]),
}

/// How long a completer may run (with those it hands the line over to).
const COMPLETE_BUDGET: Duration = Duration::from_secs(2);

/// How long interactive hooks (`precmd`, `preexec`, `chpwd`, `prompt-vars`,
/// `prompt-rewrite`) may run before being stopped so a stuck plugin cannot
/// freeze the prompt.
const HOOK_BUDGET: Duration = Duration::from_secs(2);

/// How many times a completer may hand the line over to another one.
const MAX_DELEGATIONS: usize = 4;

/// How much a call into extension code may raise the shell's peak memory
/// use (in KiB) before luish warns.
const MEMORY_WARNING: u64 = 256 << 10;

/// How much a call into extension code may raise the shell's peak memory
/// use (in KiB) before luish aborts it to prevent OOMing the shell.
const MEMORY_LIMIT: u64 = 512 << 10;

pub struct Host {
    /// Created when the first Rhai code is loaded.
    engine: OnceCell<Engine>,
    plugins: RefCell<Vec<Plugin>>,
    hooks: RefCell<Vec<(HookKind, Callback)>>,
    /// The completers, by command name.
    completers: RefCell<Vec<(Vec<u8>, Callback)>>,
    /// The built-ins that extensions registered, by name.
    builtins: RefCell<Vec<(Vec<u8>, Callback)>>,
    /// The custom line-editor widgets that extensions registered, by name.
    widgets: RefCell<Vec<(Vec<u8>, Callback)>>,
    next_id: Cell<u32>,
    /// The hook kinds whose hooks are running, so that a hook doesn't
    /// trigger itself (a `chpwd` hook that runs `cd`).
    running: RefCell<Vec<HookKind>>,
    /// The modules that extensions imported, by absolute path. Modules under a
    /// plugin's directory are evicted when that plugin is unloaded or reloaded.
    modules: RefCell<HashMap<Vec<u8>, Shared<Module>>>,
    /// What `sh::capture_cached` ran.
    captures: RefCell<CaptureCache>,
    /// What `sh::cache_put` kept.
    values: RefCell<ValueCache>,
}

thread_local! {
    /// The shell, while extension code runs.
    static SHELL: Cell<*mut Shell> = const { Cell::new(std::ptr::null_mut()) };
    /// The plugin whose extension is running (0 for none).
    static CURRENT: Cell<u32> = const { Cell::new(0) };
    /// Set when shell code run by an extension exits the shell: the
    /// extension stops, and the exit happens once it has.
    static EXIT: Cell<Option<i32>> = const { Cell::new(None) };
    /// When extension code that the user is waiting for must stop.
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Peak RSS limit (in KiB) for the outermost extension call.
    static RSS_LIMIT: Cell<Option<u64>> = const { Cell::new(None) };
}

/// The values with which luish stops a script (`ErrorTerminated`), which
/// are not errors to report: the shell is exiting, or SIGINT arrived.
const EXITING: &str = "luish:exit";
pub(super) const INTERRUPTED: &str = "luish:interrupt";
pub(super) const TIMEOUT: &str = "luish:timeout";
pub(super) const MEMORY_EXCEEDED: &str = "luish:memory";

pub(super) fn deadline() -> Option<Instant> {
    DEADLINE.get()
}

pub(super) fn stop_err<T>(why: &str) -> RhaiResult<T> {
    Err(stop(why))
}

struct DeadlineGuard(Option<Instant>);

impl DeadlineGuard {
    fn push(budget: Duration) -> DeadlineGuard {
        let want = Instant::now() + budget;
        let prev = DEADLINE.get();
        let next = Some(prev.map_or(want, |p| p.min(want)));
        DEADLINE.set(next);
        DeadlineGuard(prev)
    }
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        DEADLINE.set(self.0);
    }
}

struct RunningGuard<'a> {
    running: &'a RefCell<Vec<HookKind>>,
    kinds: &'a [HookKind],
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.running.borrow_mut().retain(|k| !self.kinds.contains(k));
    }
}

fn stop(why: &str) -> Box<EvalAltResult> {
    EvalAltResult::ErrorTerminated(why.into(), Position::NONE).into()
}

/// Why luish stopped the script, if it did.
fn stopped(e: &EvalAltResult) -> Option<String> {
    match e.unwrap_inner() {
        EvalAltResult::ErrorTerminated(v, _) => v.clone().into_string().ok(),
        _ => None,
    }
}

pub(super) fn error<T>(msg: impl Into<String>) -> RhaiResult<T> {
    Err(msg.into().into())
}

struct EnterGuard {
    prev_sh: *mut Shell,
    prev_id: u32,
    prev_rss_limit: Option<u64>,
}

impl Drop for EnterGuard {
    fn drop(&mut self) {
        SHELL.set(self.prev_sh);
        CURRENT.set(self.prev_id);
        RSS_LIMIT.set(self.prev_rss_limit);
    }
}

struct ShellGuard(*mut Shell);

impl Drop for ShellGuard {
    fn drop(&mut self) {
        SHELL.set(self.0);
    }
}

/// Clears thread-local Rhai bridge state in a forked subshell child so it
/// does not inherit the parent's `SHELL` pointer, plugin id, or deadline.
pub(super) fn reset_child() {
    SHELL.set(std::ptr::null_mut());
    CURRENT.set(0);
    DEADLINE.set(None);
    RSS_LIMIT.set(None);
    IMPORTING.with(|s| s.borrow_mut().clear());
}

/// Runs `f`, which calls into Rhai for plugin `id`, with the shell
/// available to the `sh` functions. Returns `Err` if the shell must exit.
fn enter<R>(sh: &mut Shell, id: u32, f: impl FnOnce() -> R) -> Result<R, Flow> {
    let prev_sh = SHELL.replace(sh as *mut Shell);
    let prev_id = CURRENT.replace(id);
    // Only the outermost call is measured, so that a nested one (through
    // `sh::run`, which nulls `SHELL`) keeps the outer `RSS_LIMIT` and isn't
    // reported twice.
    let rss = RSS_LIMIT.get().is_none().then(sys::max_rss);
    let prev_rss_limit = match rss {
        Some(before) => RSS_LIMIT.replace(Some(before.saturating_add(MEMORY_LIMIT))),
        None => RSS_LIMIT.get(),
    };
    let guard = EnterGuard {
        prev_sh,
        prev_id,
        prev_rss_limit,
    };
    let r = f();
    drop(guard);
    if let Some(before) = rss {
        let after = sys::max_rss();
        if after.saturating_sub(before) > MEMORY_WARNING {
            let name = match &sh.plugins {
                Some(h) => h.plugins.borrow().iter().find(|p| p.id == id).map(|p| p.name.clone()),
                None => None,
            };
            let name = name.map_or("plugin run".into(), |n| String::from_utf8_lossy(&n).into_owned());
            sh.error(format!(
                "warning: {name}: memory use grew by {} MiB in extension code (peak {} MiB)",
                (after - before) >> 10,
                after >> 10
            ));
        }
    }
    match EXIT.take() {
        Some(n) => Err(Flow::Exit(n)),
        None => Ok(r),
    }
}

/// Gives an `sh` function the shell.
pub(super) fn with_shell<R>(f: impl FnOnce(&mut Shell) -> RhaiResult<R>) -> RhaiResult<R> {
    let p = SHELL.replace(std::ptr::null_mut());
    if p.is_null() {
        return error("the shell is not available here");
    }
    let _guard = ShellGuard(p);
    // SAFETY: `enter` set the pointer from a `&mut Shell` that its caller
    // doesn't use until the call into Rhai returns; `SHELL` is nulled while
    // `f` runs (and restored on drop) so direct re-entry cannot alias `&mut Shell`.
    f(unsafe { &mut *p })
}

fn host(sh: &Shell) -> RhaiResult<Rc<Host>> {
    match &sh.plugins {
        Some(h) => Ok(h.clone()),
        None => error("no plugin host"),
    }
}

/// The directory of the plugin whose code is running.
fn current_dir() -> RhaiResult<Vec<u8>> {
    with_shell(|sh| {
        let host = host(sh)?;
        let plugins = host.plugins.borrow();
        match plugins.iter().find(|p| p.id == CURRENT.get()) {
            Some(p) => Ok(p.dir.clone()),
            None => error("no plugin is running"),
        }
    })
}

/// `sh::plugin_options()`: the options of the running plugin, as a map.
fn current_options() -> RhaiResult<rhai::Map> {
    with_shell(|sh| {
        let host = host(sh)?;
        let plugins = host.plugins.borrow();
        let Some(p) = plugins.iter().find(|p| p.id == CURRENT.get()) else {
            return error("no plugin is running");
        };
        Ok(p.options
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    OptValue::Str(s) => Dynamic::from(s.clone()),
                    OptValue::Int(n) => Dynamic::from(*n),
                    OptValue::Bool(b) => Dynamic::from(*b),
                };
                (k.into(), v)
            })
            .collect())
    })
}

/// The directory that `import` resolves relative to in code without a
/// file: the plugin's, or for `plugin run -c`, the current directory.
fn import_dir() -> RhaiResult<Vec<u8>> {
    if CURRENT.get() != 0 {
        return current_dir();
    }
    with_shell(|sh| match &sh.curdir {
        Some(d) => Ok(d.clone()),
        None => error("no current directory"),
    })
}

/// The file of `import "@SOURCE/PATH/MODULE"` (`name`), without `.rhai`:
/// MODULE in the directory of the loaded plugin `SOURCE/PATH`, the one
/// with the longest name that fits (MODULE can be in a subdirectory). A
/// plugin loaded under a name without its source (from the plugin
/// directory, by path, or a source of its own) is `PATH` (only the source
/// is left out, so a plugin of a collection can't stand in for another).
fn other_plugin(name: &str, pos: Position) -> RhaiResult<Vec<u8>> {
    // (Not `ErrorModuleNotFound`, which Rhai replaces with its own, without
    // the reason.)
    let not_found = |why: String| EvalAltResult::ErrorRuntime(format!("import {name}: {why}").into(), pos).into();
    let parts: Vec<&str> = name[1..].split('/').collect();
    if parts.len() < 3 || parts.contains(&"") {
        return Err(not_found("write @SOURCE/PLUGIN/MODULE".into()));
    }
    let found = with_shell(|sh| {
        let host = host(sh)?;
        let plugins = host.plugins.borrow();
        // The plugin is `parts[from..end]`, and has at least PLUGIN.
        let find = |from: usize| {
            (2..parts.len()).rev().find_map(|end| {
                let want = to_bytes(&parts[from..end].join("/"));
                let p = plugins.iter().find(|p| p.name == want && p.code.is_none())?;
                Some((p.dir.clone(), end))
            })
        };
        Ok(find(0).or_else(|| find(1)))
    })?;
    match found {
        Some((dir, end)) => Ok([dir, b"/".to_vec(), to_bytes(&parts[end..].join("/"))].concat()),
        None => {
            let plugin = parts[..parts.len() - 1].join("/");
            Err(not_found(format!(
                "the plugin {plugin} is not loaded (add \"{plugin}\" to [dependencies] in plugin.toml)"
            )))
        }
    }
}

thread_local! {
    /// Modules currently being evaluated by [`Resolver::resolve`], to catch
    /// cyclic `import`s before they overflow the stack.
    static IMPORTING: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

struct ImportGuard;

impl Drop for ImportGuard {
    fn drop(&mut self) {
        IMPORTING.with(|s| {
            s.borrow_mut().pop();
        });
    }
}

/// Resolves `import "NAME"` to `NAME.rhai` in the directory of the file
/// that does the import (or an absolute path, or `@SOURCE/PATH/MODULE`,
/// in another plugin). That file is the source of the code running
/// (`AST::set_source`, which Rhai also gives the functions and closures
/// defined in it, and `Module::set_id`), an absolute path; for code without
/// one, it is the plugin's directory ([`import_dir`]).
struct Resolver;

impl ModuleResolver for Resolver {
    fn resolve(&self, engine: &Engine, source: Option<&str>, name: &str, pos: Position) -> RhaiResult<Shared<Module>> {
        let mut path = match (name.as_bytes().first(), source.filter(|s| s.starts_with('/'))) {
            (Some(b'@'), _) => other_plugin(name, pos)?,
            (Some(b'/'), _) => to_bytes(name),
            (_, Some(file)) => {
                let file = to_bytes(file);
                let dir = &file[..file.iter().rposition(|&c| c == b'/').unwrap_or(0) + 1];
                [dir, &to_bytes(name)].concat()
            }
            (_, None) => [import_dir()?, b"/".to_vec(), to_bytes(name)].concat(),
        };
        path.extend_from_slice(b".rhai");
        // (`import "../x"`: the same file is the same module.)
        let path = crate::builtins::cd::canonicalize(&path);
        let cached = with_shell(|sh| Ok(host(sh)?.modules.borrow().get(&path).cloned()))?;
        if let Some(m) = cached {
            return Ok(m);
        }
        let in_module = |e| Box::new(EvalAltResult::ErrorInModule(name.into(), e, pos));
        if IMPORTING.with(|s| s.borrow().contains(&path)) {
            return Err(in_module("cyclic import".into()));
        }
        let text = match std::fs::read(std::ffi::OsStr::from_bytes(&path)) {
            Ok(t) => String::from_utf8(t).map_err(|_| in_module("not valid UTF-8".into()))?,
            Err(_) => return Err(EvalAltResult::ErrorModuleNotFound(name.into(), pos).into()),
        };
        let mut ast = engine.compile(&text).map_err(|e| in_module(e.into()))?;
        ast.set_source(to_str(&path));
        IMPORTING.with(|s| s.borrow_mut().push(path.clone()));
        let _guard = ImportGuard;
        let mut m = Module::eval_ast_as_new(Scope::new(), &ast, engine).map_err(in_module)?;
        // The source of calls to its functions (`m::f()`).
        m.set_id(to_str(&path));
        let m: Shared<Module> = m.into();
        with_shell(|sh| {
            host(sh)?.modules.borrow_mut().insert(path, m.clone());
            Ok(())
        })?;
        Ok(m)
    }
}

fn check_name(name: &str) -> RhaiResult<()> {
    let b = name.as_bytes();
    if b.first().is_some_and(|&c| crate::lexer::is_name_start(c)) && b.iter().all(|&c| crate::lexer::is_name_char(c)) {
        Ok(())
    } else {
        error(format!("{name}: bad variable name"))
    }
}

/// Converts a Rhai string to shell bytes that can't hold NUL (arguments,
/// variable values).
pub(super) fn to_shell(s: &str) -> RhaiResult<Vec<u8>> {
    let b = to_bytes(s);
    if b.contains(&0) {
        return error("string contains a NUL byte");
    }
    Ok(b)
}

/// An element of an array or map given to `setvar`, which must be a string.
fn shell_string(v: &Dynamic) -> RhaiResult<Vec<u8>> {
    match v.read_lock::<rhai::ImmutableString>() {
        Some(s) => to_shell(&s),
        None => error(format!("setvar: an element can't be {}", v.type_name())),
    }
}

fn hook_kind(name: &str) -> Option<HookKind> {
    match name {
        "chpwd" => Some(HookKind::Chpwd),
        "prompt-vars" => Some(HookKind::PromptVars),
        "prompt-rewrite" => Some(HookKind::PromptRewrite),
        "post-rc" => Some(HookKind::PostRc),
        "precmd" => Some(HookKind::Precmd),
        "preexec" => Some(HookKind::Preexec),
        "exit" => Some(HookKind::Exit),
        "command-not-found" => Some(HookKind::CommandNotFound),
        _ => None,
    }
}

/// Registers `f` for the running plugin with `add`.
fn register(f: FnPtr, add: impl FnOnce(&Host, Callback)) -> RhaiResult<()> {
    with_shell(|sh| {
        let host = host(sh)?;
        let plugin = CURRENT.get();
        let (ast, path) = {
            let plugins = host.plugins.borrow();
            let Some((p, Some(ast))) = plugins.iter().find(|p| p.id == plugin).map(|p| (p, &p.ast)) else {
                if plugin == 0 {
                    return error("plugin run can't register functions (use plugin load -c)");
                }
                return error("no plugin is running");
            };
            (ast.clone(), Rc::from(p.path.as_slice()))
        };
        let n = f.curry().len() + 1;
        let takes_arg = ast
            .iter_functions()
            .any(|d| d.name == f.fn_name() && d.params.len() == n);
        add(
            &host,
            Callback {
                plugin,
                f,
                ast,
                path,
                takes_arg,
            },
        );
        Ok(())
    })
}

/// `sh::capture_sh(script)`: runs `script` in a subshell, as `$(...)` does,
/// and returns its status and its output without trailing newlines.
fn capture_sh(sh: &mut Shell, script: &[u8]) -> RhaiResult<rhai::Map> {
    match super::capture(sh, script) {
        Ok((status, out)) => Ok(captured(status, out, None)),
        Err(why @ (TIMEOUT | INTERRUPTED | MEMORY_EXCEEDED)) => stop_err(why),
        Err(e) => error(format!("capture_sh: {e}")),
    }
}

/// Options for `sh::capture` and `sh::capture_cached`.
struct CaptureOpts {
    stderr: super::Stderr,
    timeout: Option<Duration>,
    env: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    cwd: Option<Vec<u8>>,
    stdin: Option<Vec<u8>>,
}

impl Default for CaptureOpts {
    fn default() -> Self {
        Self {
            stderr: super::Stderr::Discard,
            timeout: None,
            env: Vec::new(),
            cwd: None,
            stdin: None,
        }
    }
}

fn parse_stderr(name: &str, stderr: &str) -> RhaiResult<super::Stderr> {
    use super::Stderr;
    match stderr {
        "discard" => Ok(Stderr::Discard),
        "inherit" => Ok(Stderr::Inherit),
        "merge" => Ok(Stderr::Merge),
        "return" => Ok(Stderr::Return),
        _ => error(format!(
            r#"{name}: stderr is "discard", "inherit", "merge" or "return", not "{stderr}""#
        )),
    }
}

fn parse_capture_opts(name: &str, map: rhai::Map) -> RhaiResult<CaptureOpts> {
    let mut opts = CaptureOpts::default();
    for (k, v) in map {
        match k.as_str() {
            "stderr" => {
                let Ok(s) = v.into_immutable_string() else {
                    return error(format!("{name}: stderr must be a string"));
                };
                opts.stderr = parse_stderr(name, &s)?;
            }
            "timeout" => {
                if v.is_unit() {
                    opts.timeout = None;
                } else {
                    let secs = if let Ok(n) = v.as_int() {
                        n as f64
                    } else if let Ok(f) = v.as_float() {
                        f
                    } else {
                        return error(format!("{name}: timeout must be a positive number"));
                    };
                    if !secs.is_finite() || secs <= 0.0 {
                        return error(format!("{name}: timeout must be a positive number"));
                    }
                    let Ok(dur) = Duration::try_from_secs_f64(secs) else {
                        return error(format!("{name}: timeout is out of range"));
                    };
                    opts.timeout = Some(dur);
                }
            }
            "env" => {
                if v.is_unit() {
                    opts.env.clear();
                } else {
                    let Some(env_map) = v.try_cast::<rhai::Map>() else {
                        return error(format!("{name}: env must be a map"));
                    };
                    opts.env.clear();
                    opts.env.reserve(env_map.len());
                    for (ek, ev) in env_map {
                        let key = to_shell(&ek)?;
                        if key.is_empty() || key.contains(&b'=') {
                            return error(format!("{name}: invalid environment variable name: {ek}"));
                        }
                        if ev.is_unit() {
                            opts.env.push((key, None));
                        } else if let Ok(s) = ev.into_immutable_string() {
                            opts.env.push((key, Some(to_shell(&s)?)));
                        } else {
                            return error(format!("{name}: env values must be strings or ()"));
                        }
                    }
                    opts.env.sort_by(|a, b| a.0.cmp(&b.0));
                }
            }
            "cwd" => {
                if v.is_unit() {
                    opts.cwd = None;
                } else if let Ok(s) = v.into_immutable_string() {
                    let dir = to_shell(&s)?;
                    if dir.is_empty() {
                        return error(format!("{name}: cwd must be a non-empty string"));
                    }
                    opts.cwd = Some(dir);
                } else {
                    return error(format!("{name}: cwd must be a string"));
                }
            }
            "stdin" => {
                if v.is_unit() {
                    opts.stdin = None;
                } else if let Ok(s) = v.into_immutable_string() {
                    opts.stdin = Some(to_bytes(&s));
                } else {
                    return error(format!("{name}: stdin must be a string"));
                }
            }
            other => return error(format!(r#"{name}: unknown option "{other}""#)),
        }
    }
    Ok(opts)
}

/// The program and arguments of `sh::capture` and `sh::capture_cached`.
fn capture_argv_words(name: &str, argv: rhai::Array) -> RhaiResult<Vec<Vec<u8>>> {
    if argv.is_empty() {
        return error(format!(
            "{name}: the array is empty (it holds the program and its arguments)"
        ));
    }
    let mut words = Vec::with_capacity(argv.len());
    for w in argv {
        let Ok(w) = w.into_immutable_string() else {
            return error(format!("{name}: the array must hold strings"));
        };
        words.push(to_shell(&w)?);
    }
    Ok(words)
}

fn env_refs(env: &[(Vec<u8>, Option<Vec<u8>>)]) -> Vec<(&[u8], Option<&[u8]>)> {
    env.iter().map(|(k, v)| (k.as_slice(), v.as_deref())).collect()
}

/// `sh::capture(argv, opts)`: runs the program `argv[0]` with the
/// arguments `argv[1..]` (see [`super::capture_argv_opts`]) and returns its
/// status and its output, and with `stderr` "return", its standard error,
/// without trailing newlines.
fn capture(argv: rhai::Array, opts: CaptureOpts) -> RhaiResult<rhai::Map> {
    let words = capture_argv_words("capture", argv)?;
    let env = env_refs(&opts.env);
    let spec = super::CaptureSpec {
        env: &env,
        stderr: opts.stderr,
        timeout: opts.timeout,
        cwd: opts.cwd.as_deref(),
        stdin: opts.stdin.as_deref(),
    };
    with_shell(|sh| match super::capture_argv_opts(sh, &words, spec) {
        Ok((status, out, err)) => Ok(captured(
            status,
            out,
            (opts.stderr == super::Stderr::Return).then_some(err),
        )),
        Err(why @ (TIMEOUT | INTERRUPTED | MEMORY_EXCEEDED)) => stop_err(why),
        Err(e) => error(format!("capture: {e}")),
    })
}

/// `sh::capture_cached(ttl, argv, opts)`: what `sh::capture` returns,
/// from the run of the same program, arguments, `env` overrides and `stdin`
/// in the same directory and with the same `PATH` up to `ttl` seconds ago if
/// there was one (`capture_cache.rs`).
fn capture_cached(ttl: i64, argv: rhai::Array, opts: CaptureOpts) -> RhaiResult<rhai::Map> {
    if ttl < 0 {
        return error(format!(
            "capture_cached: the time to keep the output is negative: {ttl}"
        ));
    }
    let words = capture_argv_words("capture_cached", argv)?;
    let mode = opts.stderr;
    let result = |status, out, err| captured(status, out, (mode == super::Stderr::Return).then_some(err));
    with_shell(|sh| {
        if ttl == 0 {
            let env = env_refs(&opts.env);
            let spec = super::CaptureSpec {
                env: &env,
                stderr: mode,
                timeout: opts.timeout,
                cwd: opts.cwd.as_deref(),
                stdin: opts.stdin.as_deref(),
            };
            return match super::capture_argv_opts(sh, &words, spec) {
                Ok((status, out, err)) => Ok(result(status, out, err)),
                Err(why @ (TIMEOUT | INTERRUPTED | MEMORY_EXCEEDED)) => stop_err(why),
                Err(e) => error(format!("capture_cached: {e}")),
            };
        }
        let host = host(sh)?;
        let base_dir = sh.curdir.clone().or_else(sys::getcwd).unwrap_or_default();
        let dir = match &opts.cwd {
            Some(c) if c.starts_with(b"/") => crate::builtins::cd::canonicalize(c),
            Some(c) => crate::builtins::cd::canonicalize(&[base_dir.as_slice(), b"/", c.as_slice()].concat()),
            None => base_dir,
        };
        let key = capture_cache::Key {
            argv: words,
            env: opts.env,
            stdin: opts.stdin,
            stderr: mode as u8,
            dir,
            path: sh.get_var(b"PATH").unwrap_or_default(),
        };
        if let Some(e) = host.captures.borrow().get(&key, Instant::now()) {
            return Ok(result(e.status, e.out.clone(), e.err.clone()));
        }
        let env = env_refs(&key.env);
        let spec = super::CaptureSpec {
            env: &env,
            stderr: mode,
            timeout: opts.timeout,
            cwd: opts.cwd.as_deref(),
            stdin: key.stdin.as_deref(),
        };
        match super::capture_argv_opts(sh, &key.argv, spec) {
            Ok((status, out, err)) => {
                let r = result(status, out.clone(), err.clone());
                host.captures
                    .borrow_mut()
                    .insert(key, ttl as u64, status, out, err, Instant::now());
                Ok(r)
            }
            Err(why @ (TIMEOUT | INTERRUPTED | MEMORY_EXCEEDED)) => stop_err(why),
            Err(e) => error(format!("capture_cached: {e}")),
        }
    })
}

/// The paths of `sh::cache_get`'s and `sh::cache_put`'s `files`.
fn cache_files(what: &str, files: rhai::Array) -> RhaiResult<Vec<Vec<u8>>> {
    let mut paths = Vec::with_capacity(files.len());
    for file in files {
        match file.into_immutable_string() {
            Ok(s) => paths.push(to_shell(&s)?),
            Err(_) => return error(format!("{what}: the array of files must hold strings")),
        }
    }
    Ok(paths)
}

/// The plugin that owns a `sh::cache_get` / `sh::cache_put` entry and the
/// source-scoped cache key: keyed by the calling file/module so a shared
/// library module (such as `@std/completion/lib`) shares one cache across all
/// callers without colliding with a caller's own keys, and is dropped when
/// its owning plugin is unloaded or reloaded.
fn cache_scope(host: &Host, source: Option<&str>, key: &str) -> (u32, String) {
    let Some(src) = source else {
        return (CURRENT.get(), key.to_string());
    };
    let src_bytes = to_bytes(src);
    let plugins = host.plugins.borrow();
    // 1. Exact file match (single-file plugin).
    let owner = plugins
        .iter()
        .find(|p| !p.abs.is_empty() && p.abs == src_bytes)
        .map(|p| p.id)
        // 2. Longest matching directory plugin (`p.abs == p.dir`).
        .or_else(|| {
            plugins
                .iter()
                .filter(|p| {
                    !p.dir.is_empty()
                        && p.abs == p.dir
                        && (src_bytes == p.dir
                            || (p.dir == b"/" && src_bytes.starts_with(b"/"))
                            || (src_bytes.starts_with(&p.dir) && src_bytes.get(p.dir.len()) == Some(&b'/')))
                })
                .max_by_key(|p| p.dir.len())
                .map(|p| p.id)
        })
        .unwrap_or_else(|| CURRENT.get());
    (owner, format!("{src}\0{key}"))
}

/// `sh::cache_get(key, files)`: a copy of what `sh::cache_put` kept for
/// `key` (in the calling module/file), if it is fresh and the files `files`
/// are as they were, or else `()` (`value_cache.rs`). A miss notes the files
/// as they are now, for the `cache_put` that follows.
fn cache_get(source: Option<&str>, key: &str, files: rhai::Array) -> RhaiResult<Dynamic> {
    let paths = cache_files("cache_get", files)?;
    let host = with_shell(|sh| host(sh))?;
    let (plugin, scoped) = cache_scope(&host, source, key);
    let mut values = host.values.borrow_mut();
    if let Some(v) = values.get(plugin, &scoped, &paths, Instant::now(), value_cache::stamp) {
        return Ok(v);
    }
    values.missed(plugin, &scoped, paths, value_cache::stamp);
    Ok(Dynamic::UNIT)
}

/// `sh::cache_put(key, ttl, files, value)`: keeps `value` for `key` (in
/// the calling module/file) for `ttl` seconds, with the files as the last
/// `cache_get` of `key` found them (or as they are now), and returns it.
fn cache_put(source: Option<&str>, key: &str, ttl: i64, files: rhai::Array, value: Dynamic) -> RhaiResult<Dynamic> {
    if ttl < 0 {
        return error(format!("cache_put: the time to keep the value is negative: {ttl}"));
    }
    let paths = cache_files("cache_put", files)?;
    if value.is_unit() {
        return Ok(value);
    }
    let host = with_shell(|sh| host(sh))?;
    let (plugin, scoped) = cache_scope(&host, source, key);
    let mut values = host.values.borrow_mut();
    let files = values.stamps(plugin, &scoped, paths, value_cache::stamp);
    values.insert(plugin, scoped, ttl as u64, files, value.clone(), Instant::now());
    Ok(value)
}

/// `#{status, out}`, and `err` if there is one, with NUL bytes and trailing
/// newlines removed, as `$(...)` removes them.
fn captured(status: i32, out: Vec<u8>, err: Option<Vec<u8>>) -> rhai::Map {
    let text = |mut b: Vec<u8>| {
        b.retain(|&c| c != 0);
        while b.last() == Some(&b'\n') {
            b.pop();
        }
        to_str(&b)
    };
    let mut m = rhai::Map::new();
    m.insert("status".into(), (status as i64).into());
    m.insert("out".into(), text(out).into());
    if let Some(err) = err {
        m.insert("err".into(), text(err).into());
    }
    m
}

/// `sh::read_line()`: a line from fd 0 without its newline, or `()` at end
/// of file. As the `read` built-in, it reads a byte at a time, so that
/// what follows the line is left for the next command.
fn read_line() -> RhaiResult<Dynamic> {
    let mut line = Vec::new();
    let mut buf = [0u8; 1];
    loop {
        if signals::is_pending(libc::SIGINT) {
            return Err(stop(INTERRUPTED));
        }
        if let Some(d) = DEADLINE.get() {
            let mut p = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            match sys::poll_until(std::slice::from_mut(&mut p), Some(d)) {
                Ok(true) => {}
                Ok(false) => return stop_err(TIMEOUT),
                Err(libc::EINTR) if signals::is_pending(libc::SIGINT) => return Err(stop(INTERRUPTED)),
                Err(_) if line.is_empty() => return Ok(Dynamic::UNIT),
                Err(_) => break,
            }
        }
        match sys::read(0, &mut buf, true) {
            Ok(1) if buf[0] == b'\n' => break,
            Ok(1) => line.push(buf[0]),
            Err(libc::EINTR) if !signals::is_pending(libc::SIGINT) => {}
            Err(libc::EINTR) => return Err(stop(INTERRUPTED)),
            _ if line.is_empty() => return Ok(Dynamic::UNIT),
            _ => break,
        }
    }
    Ok(to_str(&line).into())
}

/// The message of a string thrown (with `throw`, or by an `sh` function),
/// as shell bytes.
fn thrown(e: &EvalAltResult) -> Option<Vec<u8>> {
    match e.unwrap_inner() {
        EvalAltResult::ErrorRuntime(v, _) => v.read_lock::<rhai::ImmutableString>().map(|s| to_bytes(&s)),
        _ => None,
    }
}

/// The exit status for what an extension's built-in returned: `()` is 0,
/// a boolean true 0 and false 1, and an integer is taken modulo 256, as
/// `return` does.
fn builtin_status(v: Dynamic) -> Result<i32, String> {
    if v.is_unit() {
        Ok(0)
    } else if let Some(b) = v.clone().try_cast::<bool>() {
        Ok(!b as i32)
    } else if let Some(n) = v.clone().try_cast::<i64>() {
        Ok((n & 0xff) as i32)
    } else {
        Err(format!("returned {}, not a status", v.type_name()))
    }
}

/// What a completer answered: candidates (as `candidates` gives them), or
/// another command line to complete with its own completer, in the
/// directory `dir` if it is given.
enum Answer {
    Candidates(Option<(usize, Vec<Candidate>)>),
    Delegate {
        words: Vec<Vec<u8>>,
        index: usize,
        dir: Option<Vec<u8>>,
    },
}

/// Converts what a completer returned for the word `word`: a map with
/// `delegate` (the words of a command line) and `index` (the word being
/// completed in it, which must be `word`) hands the line over to the
/// completer of its first word, and anything else gives candidates.
fn answer(r: Dynamic, word: &[u8]) -> RhaiResult<Answer> {
    let Some(m) = r
        .read_lock::<rhai::Map>()
        .filter(|m| m.contains_key("delegate"))
        .map(|m| m.clone())
    else {
        return candidates(r, word).map(Answer::Candidates);
    };
    let string = |d: Dynamic| d.into_immutable_string().map(|s| to_bytes(&s));
    let words = match m["delegate"].clone().try_cast::<rhai::Array>() {
        Some(a) => a.into_iter().map(string).collect::<Result<Vec<_>, _>>(),
        None => Err("not an array"),
    };
    let Ok(words) = words else {
        return error("a completer's delegate must be an array of strings");
    };
    if words.first().is_none_or(|w| w.is_empty()) {
        return error("a completer's delegate must start with a command name");
    }
    let index = m.get("index").and_then(|i| i.as_int().ok());
    let index = match index.and_then(|i| usize::try_from(i).ok()) {
        Some(i) if i >= 1 && i < words.len() && words[i] == word => i,
        _ => return error("a completer's index must be that of the word being completed in its delegate"),
    };
    let dir = match m.get("dir") {
        None => None,
        Some(d) => match string(d.clone()) {
            Ok(d) if !d.is_empty() => Some(d),
            _ => return error("a completer's dir must be a directory name"),
        },
    };
    Ok(Answer::Delegate { words, index, dir })
}

/// Converts what a completer returned for the word `word`: `()` for the
/// default completion, or an array of strings and of maps with a `value`
/// and an optional `display`, `desc`, `suffix`, `group` and `kind`, or a
/// map with such an array (`candidates`) and the start of the word they
/// leave alone (`prefix`). Gives the candidates and the length of the
/// prefix.
fn candidates(r: Dynamic, word: &[u8]) -> RhaiResult<Option<(usize, Vec<Candidate>)>> {
    if r.is_unit() {
        return Ok(None);
    }
    let (prefix, r) = match r.try_cast_result::<rhai::Map>() {
        Ok(mut m) => {
            let prefix = match m.remove("prefix") {
                None => Vec::new(),
                Some(p) => match p.into_immutable_string() {
                    Ok(p) => to_bytes(&p),
                    Err(_) => return error("a completer's prefix must be a string"),
                },
            };
            if !word.starts_with(&prefix) {
                return error("a completer's prefix must begin the word");
            }
            (prefix.len(), m.remove("candidates").unwrap_or_default())
        }
        Err(r) => (0, r),
    };
    let Some(items) = r.try_cast::<rhai::Array>() else {
        return error("a completer must return an array, a map or ()");
    };
    let string = |d: &Dynamic, what: &str| match d.clone().into_immutable_string() {
        Ok(s) => Ok(to_bytes(&s)),
        Err(_) => error(format!("a candidate's {what} must be a string")),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if item.is_string() {
            out.push(Candidate::word(&string(&item, "value")?));
            continue;
        }
        let Some(m) = item.try_cast::<rhai::Map>() else {
            return error("a candidate must be a string or a map");
        };
        let Some(value) = m.get("value") else {
            return error("a candidate has no value");
        };
        let mut c = Candidate::word(&string(value, "value")?);
        if let Some(d) = m.get("display") {
            c.display = Some(string(d, "display")?);
        }
        if let Some(d) = m.get("desc") {
            c.desc = Some(string(d, "desc")?);
        }
        if let Some(s) = m.get("suffix") {
            let s = string(s, "suffix")?;
            c.suffix = if s.is_empty() { Suffix::None } else { Suffix::Close(s) };
        }
        if let Some(g) = m.get("group") {
            c.group = string(g, "group")?;
        }
        if let Some(k) = m.get("kind") {
            let k = string(k, "kind")?;
            c.kind = match k.as_slice() {
                b"plain" | b"" => CandidateKind::Plain,
                b"dir" => CandidateKind::Dir,
                b"executable" => CandidateKind::Exec,
                _ => {
                    return error(format!(
                        r#"a candidate's kind must be "plain", "dir" or "executable", not "{}""#,
                        to_str(&k)
                    ));
                }
            };
        }
        out.push(c);
    }
    Ok(Some((prefix, out)))
}

/// `sh::glob(pattern, dir)`: the paths that `pattern` matches in `dir`,
/// relative to it (`expand::glob::glob_in`).
fn glob(pattern: &str, dir: &str) -> RhaiResult<rhai::Array> {
    let d = DEADLINE.get();
    let res = crate::expand::glob::glob_in(&to_shell(dir)?, &to_shell(pattern)?, d);
    if signals::is_pending(libc::SIGINT) {
        return Err(stop(INTERRUPTED));
    }
    if d.is_some_and(|t| Instant::now() >= t) {
        return stop_err(TIMEOUT);
    }
    match res {
        Ok(paths) => Ok(paths.iter().map(|p| Dynamic::from(to_str(p))).collect()),
        Err(msg) => error(format!("glob: {pattern}: bad glob qualifier: {msg}")),
    }
}

fn term_size(size: Option<(usize, usize)>) -> Dynamic {
    match size {
        Some((cols, rows)) if cols > 0 && rows > 0 => {
            let mut m = rhai::Map::new();
            m.insert("cols".into(), (cols as i64).into());
            m.insert("rows".into(), (rows as i64).into());
            m.into()
        }
        _ => Dynamic::UNIT,
    }
}

fn sh_module() -> Module {
    let mut m = Module::new();
    m.set_native_fn("hook", |kind: &str, f: FnPtr| {
        let Some(kind) = hook_kind(kind) else {
            return error(format!("unknown hook: {kind}"));
        };
        register(f, |host, cb| host.hooks.borrow_mut().push((kind, cb)))
    });
    m.set_native_fn("completer", |command: &str, f: FnPtr| {
        let command = to_bytes(command);
        register(f, |host, cb| {
            let mut completers = host.completers.borrow_mut();
            completers.retain(|c| c.0 != command);
            completers.push((command, cb));
        })
    });
    m.set_native_fn("builtin", |name: &str, f: FnPtr| {
        let name = to_shell(name)?;
        if name.is_empty() || name.contains(&b'/') {
            return error(format!("builtin: {}: bad command name", to_str(&name)));
        }
        if crate::builtins::names().any(|b| b == name) {
            return error(format!("builtin: {}: is a shell builtin", to_str(&name)));
        }
        register(f, |host, cb| {
            let mut builtins = host.builtins.borrow_mut();
            builtins.retain(|b| b.0 != name);
            builtins.push((name, cb));
        })
    });
    m.set_native_fn("widget", |name: &str, f: FnPtr| {
        let name = to_shell(name)?;
        if name.is_empty()
            || name[0] == b'-'
            || !name
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return error(format!("widget: {}: bad widget name", to_str(&name)));
        }
        if crate::interactive::keys::is_builtin_widget(&name) {
            return error(format!("widget: {}: is a built-in widget", to_str(&name)));
        }
        register(f, |host, cb| {
            let mut widgets = host.widgets.borrow_mut();
            widgets.retain(|w| w.0 != name);
            widgets.push((name, cb));
        })
    });
    m.set_native_fn("read_line", read_line);
    m.set_native_fn("capture", |argv: rhai::Array| capture(argv, CaptureOpts::default()));
    m.set_native_fn("capture", |argv: rhai::Array, stderr: &str| {
        let opts = CaptureOpts {
            stderr: parse_stderr("capture", stderr)?,
            ..CaptureOpts::default()
        };
        capture(argv, opts)
    });
    m.set_native_fn("capture", |argv: rhai::Array, opts: rhai::Map| {
        let opts = parse_capture_opts("capture", opts)?;
        capture(argv, opts)
    });
    m.set_native_fn("capture", |_: &str| -> RhaiResult<rhai::Map> {
        error("capture: takes an array, the program and its arguments (sh::capture_sh runs shell code)")
    });
    m.set_native_fn("capture_cached", |ttl: i64, argv: rhai::Array| {
        capture_cached(ttl, argv, CaptureOpts::default())
    });
    m.set_native_fn("capture_cached", |ttl: i64, argv: rhai::Array, stderr: &str| {
        let opts = CaptureOpts {
            stderr: parse_stderr("capture_cached", stderr)?,
            ..CaptureOpts::default()
        };
        capture_cached(ttl, argv, opts)
    });
    m.set_native_fn("capture_cached", |ttl: i64, argv: rhai::Array, opts: rhai::Map| {
        let opts = parse_capture_opts("capture_cached", opts)?;
        capture_cached(ttl, argv, opts)
    });
    m.set_native_fn("cache_get", |ctx: rhai::NativeCallContext, key: &str| {
        cache_get(ctx.call_source(), key, rhai::Array::new())
    });
    m.set_native_fn(
        "cache_get",
        |ctx: rhai::NativeCallContext, key: &str, files: rhai::Array| cache_get(ctx.call_source(), key, files),
    );
    m.set_native_fn(
        "cache_put",
        |ctx: rhai::NativeCallContext, key: &str, ttl: i64, value: Dynamic| {
            cache_put(ctx.call_source(), key, ttl, rhai::Array::new(), value)
        },
    );
    m.set_native_fn(
        "cache_put",
        |ctx: rhai::NativeCallContext, key: &str, ttl: i64, files: rhai::Array, value: Dynamic| {
            cache_put(ctx.call_source(), key, ttl, files, value)
        },
    );
    m.set_native_fn("which", |name: &str| {
        let name = to_shell(name)?;
        with_shell(|sh| Ok(sh.which(&name).map_or(Dynamic::UNIT, |p| to_str(&p).into())))
    });
    m.set_native_fn("is_builtin", |name: &str| {
        let name = to_shell(name)?;
        with_shell(|sh| Ok(sh.builtin(&name).is_some() || sh.plugins.as_ref().is_some_and(|h| h.has_builtin(&name))))
    });
    m.set_native_fn("is_function", |name: &str| {
        let name = to_shell(name)?;
        with_shell(|sh| Ok(sh.functions.contains_key(&name)))
    });
    m.set_native_fn("opt", |name: &str| {
        let name = to_shell(name)?;
        with_shell(|sh| match crate::options::Options::find(&name) {
            Some(crate::options::Setting::Flag(opt, sense)) => Ok(Dynamic::from(sh.opt(opt) == sense)),
            Some(crate::options::Setting::Value(var, _)) => {
                Ok(sh.get_var(var).map_or(Dynamic::UNIT, |v| to_str(&v).into()))
            }
            None => Ok(Dynamic::UNIT),
        })
    });
    m.set_native_fn("commands", |prefix: &str| {
        let prefix = to_shell(prefix)?;
        with_shell(|sh| {
            let path = sh.get_var(b"PATH").unwrap_or_default();
            Ok(crate::path::executables(&path, &prefix)
                .iter()
                .map(|n| Dynamic::from(to_str(n)))
                .collect::<rhai::Array>())
        })
    });
    m.set_native_fn("capture_sh", |script: &str| {
        let script = to_shell(script)?;
        with_shell(|sh| capture_sh(sh, &script))
    });
    m.set_native_fn("quote", |s: &str| {
        Ok(to_str(&crate::builtins::single_quote(&to_bytes(s))))
    });
    m.set_native_fn("quote", |words: rhai::Array| {
        let mut out = Vec::new();
        for (i, w) in words.into_iter().enumerate() {
            let Ok(w) = w.into_immutable_string() else {
                return error("quote: the array must hold strings");
            };
            if i > 0 {
                out.push(b' ');
            }
            out.extend(crate::builtins::single_quote(&to_bytes(&w)));
        }
        Ok(to_str(&out))
    });
    m.set_native_fn("expand_prompt", |text: &str| {
        let text = to_shell(text)?;
        with_shell(|sh| Ok(to_str(&crate::prompt::expand(sh, &text).text)))
    });
    m.set_native_fn("matches", |pattern: &str, s: &str| {
        // As `case $s in $pattern)`: unquoted, so a backslash escapes.
        let p: Vec<XChar> = to_bytes(pattern)
            .into_iter()
            .map(|b| XChar { b, quoted: false })
            .collect();
        Ok(Pattern::new(&p).matches(&to_bytes(s)))
    });
    m.set_native_fn("glob", |pattern: &str| glob(pattern, ""));
    m.set_native_fn("glob", glob);
    m.set_native_fn("getvar", |name: &str| {
        with_shell(|sh| Ok(sh.get_var(&to_bytes(name)).map_or(Dynamic::UNIT, |v| to_str(&v).into())))
    });
    m.set_native_fn("env_or", |name: &str, fallback: Dynamic| {
        with_shell(|sh| match sh.get_var(&to_bytes(name)) {
            Some(v) if !v.is_empty() => Ok(to_str(&v).into()),
            _ => Ok(fallback),
        })
    });
    m.set_native_fn("setvar", |name: &str, value: &str| {
        check_name(name)?;
        let value = to_shell(value)?;
        with_shell(|sh| sh.try_set_var(name.as_bytes(), value).or_else(error))
    });
    m.set_native_fn("getarray", |name: &str| {
        let name = to_bytes(name);
        with_shell(|sh| {
            let elements = match sh.vars.get_value(&name) {
                Some(v) => v.elements().to_vec(),
                None => match sh.special_elements(&name) {
                    Some(e) => e,
                    None => return Ok(Dynamic::UNIT),
                },
            };
            Ok(elements
                .iter()
                .map(|e| Dynamic::from(to_str(e)))
                .collect::<rhai::Array>()
                .into())
        })
    });
    m.set_native_fn("getmap", |name: &str| {
        with_shell(|sh| {
            let Some(Value::Assoc(h)) = sh.vars.get_value(&to_bytes(name)) else {
                return Ok(Dynamic::UNIT);
            };
            let map: rhai::Map = h
                .keys()
                .iter()
                .zip(h.values())
                .map(|(k, v)| (to_str(k).into(), to_str(v).into()))
                .collect();
            Ok(map.into())
        })
    });
    m.set_native_fn("setvar", |name: &str, elements: rhai::Array| {
        check_name(name)?;
        let elements = elements.iter().map(shell_string).collect::<RhaiResult<Vec<_>>>()?;
        let value = Value::Array(Box::new(elements));
        with_shell(|sh| sh.try_set_var_value(name.as_bytes(), value).or_else(error))
    });
    m.set_native_fn("setvar", |name: &str, map: rhai::Map| {
        check_name(name)?;
        let mut h = Assoc::default();
        for (k, v) in &map {
            h.insert(&to_shell(k)?, shell_string(v)?);
        }
        let value = Value::Assoc(Box::new(h));
        with_shell(|sh| sh.try_set_var_value(name.as_bytes(), value).or_else(error))
    });
    m.set_native_fn("export", |name: &str| {
        check_name(name)?;
        with_shell(|sh| {
            sh.vars.entry(name.as_bytes()).exported = true;
            Ok(())
        })
    });
    m.set_native_fn("unsetvar", |name: &str| {
        check_name(name)?;
        with_shell(|sh| {
            if sh.unset_var(name.as_bytes()).is_err() {
                return error(format!("{name}: is read only"));
            }
            sh.var_changed(name.as_bytes());
            Ok(())
        })
    });
    m.set_native_fn("cwd", || {
        with_shell(|sh| {
            Ok(sh
                .curdir
                .clone()
                .or_else(sys::getcwd)
                .map_or_else(String::new, |d| to_str(&d)))
        })
    });
    m.set_native_fn("plugin_dir", || current_dir().map(|d| to_str(&d)));
    m.set_native_fn("plugin_options", current_options);
    m.set_native_fn("last_status", || with_shell(|sh| Ok(sh.last_status as i64)));
    m.set_native_fn("interactive", || with_shell(|sh| Ok(sh.interactive)));
    m.set_native_fn("isatty", |fd: i64| Ok(i32::try_from(fd).is_ok_and(sys::isatty)));
    m.set_native_fn("term_size", || -> RhaiResult<Dynamic> {
        Ok(term_size(sys::window_size(1).or_else(|| sys::window_size(0))))
    });
    m.set_native_fn("term_size", |fd: i64| -> RhaiResult<Dynamic> {
        Ok(term_size(i32::try_from(fd).ok().and_then(sys::window_size)))
    });
    m.set_native_fn("run", |script: &str| {
        let script = to_shell(script)?;
        with_shell(|sh| {
            let status = match sh.run_string(&script) {
                Ok(n) | Err(Flow::Error(n)) | Err(Flow::Return(n)) => n,
                Err(Flow::Break(_)) | Err(Flow::Continue(_)) => 0,
                Err(Flow::Exit(n)) => {
                    EXIT.set(Some(n));
                    return Err(stop(EXITING));
                }
            };
            sh.last_status = status;
            Ok(status as i64)
        })
    });
    m.set_native_fn("write", |fd: i64, text: &str| {
        if fd != 1 && fd != 2 {
            return error(format!("write: bad file descriptor {fd}"));
        }
        sys::write_all(fd as i32, &to_bytes(text));
        Ok(())
    });
    m
}

/// Sets the variables that a `prompt-vars` hook (from the file `path`)
/// returned: a map of names to strings, numbers or booleans, or to `()` to
/// unset one; or `()` for none. A bad value or variable is reported and
/// skipped.
fn set_prompt_vars(sh: &mut Shell, path: &[u8], v: Dynamic) {
    if v.is_unit() {
        return;
    }
    let fail = |sh: &Shell, msg: String| sh.error(format!("{}: {msg}", String::from_utf8_lossy(path)));
    let map = match v.try_cast_result::<rhai::Map>() {
        Ok(map) => map,
        Err(v) => return fail(sh, format!("prompt-vars hook returned {}, not a map", v.type_name())),
    };
    for (name, value) in map {
        let value = match value {
            v if v.is_unit() => None,
            v if v.is_string() => Some(to_bytes(&v.into_immutable_string().unwrap_or_default())),
            v if v.is_int() || v.is_float() || v.is_bool() || v.is_char() => Some(v.to_string().into_bytes()),
            v => {
                fail(sh, format!("{name}: a prompt variable can't be {}", v.type_name()));
                continue;
            }
        };
        let r = match value {
            _ if !crate::lexer::is_valid_name(name.as_bytes()) => Err(format!("{name}: bad variable name")),
            Some(value) if value.contains(&0) => Err(format!("{name}: string contains a NUL byte")),
            Some(value) => sh.try_set_var(name.as_bytes(), value),
            None => match sh.unset_var(name.as_bytes()) {
                Ok(()) => {
                    sh.var_changed(name.as_bytes());
                    Ok(())
                }
                Err(_) => Err(format!("{name}: is read only")),
            },
        };
        if let Err(msg) = r {
            fail(sh, msg);
        }
    }
}

fn write_line(fd: i32, s: &str) {
    let mut b = to_bytes(s);
    b.push(b'\n');
    sys::write_all(fd, &b);
}

fn new_engine() -> Engine {
    let mut engine = Engine::new();
    engine.register_static_module("sh", sh_module().into());
    engine.register_static_module("fs", super::fs::module().into());
    engine.register_static_module("json", super::json::module().into());
    engine.register_static_module("style", super::style::module().into());
    engine.register_static_module("toml", super::toml::module().into());
    engine.register_static_module("vcs", super::vcs::module().into());
    engine.register_fn("last_index_of", |s: &str, pat: &str| -> i64 {
        s.rfind(pat).map_or(-1, |i| s[..i].chars().count() as i64)
    });
    engine.register_fn("last_index_of", |s: &str, ch: char| -> i64 {
        s.rfind(ch).map_or(-1, |i| s[..i].chars().count() as i64)
    });
    engine.register_fn("utf8_len", |s: &str| -> i64 { s.len() as i64 });
    engine.register_fn("join", |arr: rhai::Array, sep: &str| -> String {
        let mut out = String::new();
        for (i, item) in arr.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            if let Some(s) = item.read_lock::<rhai::ImmutableString>() {
                out.push_str(&s);
            } else {
                out.push_str(&item.to_string());
            }
        }
        out
    });
    engine.set_module_resolver(Resolver);
    // `eval` compiles and runs a string, which would bypass the source and
    // id that `import` resolves relative to.
    engine.disable_symbol("eval");
    engine.on_print(|s| write_line(1, s));
    engine.on_debug(|s, _, _| write_line(2, s));
    // Ctrl-C (or a trapped SIGINT) stops extension code, as it would a
    // command. The pending signal is handled when the shell regains
    // control.
    // Code that the user waits for, such as a completer, also stops
    // when its time is up.
    // Rhai interns short strings, and once its cache is full each new one
    // scans the whole cache: that made a built-in that returns a different
    // short string each call about a fifth slower, and a long-lived shell
    // would get there anyway.
    engine.set_max_strings_interned(0);
    engine.on_progress(|ops| {
        if signals::is_pending(libc::SIGINT) {
            Some(INTERRUPTED.into())
        } else if ops % 1024 == 0 && DEADLINE.get().is_some_and(|d| Instant::now() >= d) {
            Some(TIMEOUT.into())
        } else if (ops == 64 || ops % 256 == 0) && RSS_LIMIT.get().is_some_and(|lim| sys::max_rss() > lim) {
            Some(MEMORY_EXCEEDED.into())
        } else {
            None
        }
    });
    // A buggy extension gets an error rather than exhausting the stack.
    // There are no size limits: with any of them set, Rhai measures the
    // whole container after each change, which makes building a list
    // quadratic. `enter` warns about memory use instead.
    engine.set_max_call_levels(64).set_max_expr_depths(64, 32);
    engine
}

impl Host {
    pub fn new() -> Host {
        Host {
            engine: OnceCell::new(),
            plugins: RefCell::new(Vec::new()),
            hooks: RefCell::new(Vec::new()),
            completers: RefCell::new(Vec::new()),
            builtins: RefCell::new(Vec::new()),
            widgets: RefCell::new(Vec::new()),
            next_id: Cell::new(1),
            running: RefCell::new(Vec::new()),
            modules: RefCell::new(HashMap::new()),
            captures: RefCell::default(),
            values: RefCell::default(),
        }
    }

    fn engine(&self) -> &Engine {
        self.engine.get_or_init(new_engine)
    }

    /// Before the command line `text` runs: what `sh::capture_cached` kept
    /// of a program it names is dropped.
    pub fn command_line(&self, text: &[u8]) {
        self.captures.borrow_mut().invalidate(text);
    }

    /// The names of the loaded plugins, in the order they were loaded.
    pub fn names(&self) -> Vec<Vec<u8>> {
        self.plugins.borrow().iter().map(|p| p.name.clone()).collect()
    }

    /// The loaded plugins' names and absolute paths, in the order they
    /// were loaded, but those loaded with `-c` (`inline`).
    pub fn loaded(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        self.plugins
            .borrow()
            .iter()
            .filter(|p| p.code.is_none())
            .map(|p| (p.name.clone(), p.abs.clone()))
            .collect()
    }

    /// The names and code of the plugins loaded with `plugin load -c`.
    pub fn inline(&self) -> Vec<(Vec<u8>, Rc<str>)> {
        self.plugins
            .borrow()
            .iter()
            .filter_map(|p| Some((p.name.clone(), p.code.clone()?)))
            .collect()
    }

    /// The options of the plugin loaded as `name`, if it is loaded.
    pub fn options(&self, name: &[u8]) -> Option<PluginOptions> {
        let plugins = self.plugins.borrow();
        plugins.iter().find(|p| p.name == name).map(|p| p.options.clone())
    }

    /// The options of the plugin loaded as `name`, as the arguments
    /// `OPTION=VALUE` of `plugin restore`.
    pub fn option_args(&self, name: &[u8]) -> Vec<Vec<u8>> {
        let options = self.options(name).unwrap_or_default();
        options
            .iter()
            .map(|(k, v)| format!("{k}={}", v.text()).into_bytes())
            .collect()
    }

    /// Whether `name` is loaded, and whether with `plugin load -c`.
    pub fn loaded_inline(&self, name: &[u8]) -> Option<bool> {
        let plugins = self.plugins.borrow();
        plugins.iter().find(|p| p.name == name).map(|p| p.code.is_some())
    }

    /// Reports an error from extension code, unless luish stopped it, and
    /// returns the status for it.
    fn report(sh: &Shell, path: &[u8], e: &EvalAltResult) -> i32 {
        match stopped(e).as_deref() {
            Some(INTERRUPTED) => 128 + libc::SIGINT,
            Some(EXITING) => 1,
            Some(TIMEOUT) => {
                sh.error(format!("{}: took too long", String::from_utf8_lossy(path)));
                1
            }
            Some(MEMORY_EXCEEDED) => {
                sh.error(format!("{}: used too much memory", String::from_utf8_lossy(path)));
                1
            }
            _ => {
                // The innermost error, with its position: the call stack
                // only adds noise for a hook.
                sh.error(format!("{}: {}", String::from_utf8_lossy(path), e.unwrap_inner()));
                1
            }
        }
    }

    /// Loads (or reloads) a plugin: compiles its extension, if it has
    /// one, and runs its top level, which registers its hooks.
    /// `cmd` is the command, for error messages.
    pub fn load(self: &Rc<Self>, sh: &mut Shell, cmd: &[u8], plugin: Loading) -> ExecResult {
        let Loading {
            name,
            abs,
            dir,
            rhai,
            prompt_vars,
            options,
        } = plugin;
        let Some((path, rhai_abs)) = rhai else {
            self.unload(&name);
            let id = self.next_id.get();
            self.next_id.set(id + 1);
            self.plugins.borrow_mut().push(Plugin {
                id,
                name,
                path: abs.clone(),
                abs,
                dir,
                ast: None,
                prompt_vars,
                code: None,
                options,
            });
            return Ok(0);
        };
        let Some(mut ast) = self.compile_file(sh, cmd, &path, &rhai_abs) else {
            return Ok(1);
        };
        // For `import` (`Resolver`).
        ast.set_source(to_str(&rhai_abs));
        self.start(
            sh,
            Plugin {
                id: 0,
                name,
                path,
                abs,
                dir,
                ast: Some(Rc::new(ast)),
                prompt_vars,
                code: None,
                options,
            },
        )
    }

    /// `plugin load -c CODE NAME`: loads the Rhai code `code` as the
    /// plugin `name`, whose directory (for `import` and `plugin_dir`) is
    /// `dir`. It replaces a plugin loaded so, but not one with a file.
    pub fn load_code(&self, sh: &mut Shell, cmd: &[u8], name: &[u8], code: &[u8], dir: Vec<u8>) -> ExecResult {
        let shown = String::from_utf8_lossy(name);
        let file = (self.plugins.borrow().iter())
            .find(|p| p.name == name && p.code.is_none())
            .map(|p| p.abs.clone());
        if let Some(file) = file {
            let file = String::from_utf8_lossy(&file);
            sh.berr(
                cmd,
                format!("{shown}: already loaded from {file} (plugin unload {shown} first)"),
            );
            return Ok(1);
        }
        let path = format!("{shown} (-c)").into_bytes();
        let Ok(code) = std::str::from_utf8(code) else {
            sh.berr(cmd, format!("{shown}: -c: not valid UTF-8"));
            return Ok(1);
        };
        let Some(ast) = self.compile(sh, &path, code) else {
            return Ok(1);
        };
        self.start(
            sh,
            Plugin {
                id: 0,
                name: name.to_vec(),
                path,
                abs: Vec::new(),
                dir,
                ast: Some(Rc::new(ast)),
                prompt_vars: None,
                code: Some(code.into()),
                options: Vec::new(),
            },
        )
    }

    /// Adds `plugin` (with an extension), replacing the one of the same
    /// name, and runs its extension's top level, which registers its hooks.
    fn start(&self, sh: &mut Shell, mut plugin: Plugin) -> ExecResult {
        let (Some(ast), path) = (plugin.ast.clone(), plugin.path.clone()) else {
            return Ok(0);
        };
        self.unload(&plugin.name);
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        plugin.id = id;
        self.plugins.borrow_mut().push(plugin);
        let r = enter(sh, id, || self.engine().run_ast(&ast));
        match r {
            Ok(Ok(())) => Ok(0),
            Ok(Err(e)) => {
                self.remove(id);
                Ok(Self::report(sh, &path, &e))
            }
            Err(flow) => {
                self.remove(id);
                Err(flow)
            }
        }
    }

    /// Reads and compiles the Rhai file `abs` (`path` as given, for
    /// messages), reporting why it can't.
    fn compile_file(&self, sh: &Shell, cmd: &[u8], path: &[u8], abs: &[u8]) -> Option<AST> {
        let shown = String::from_utf8_lossy(path);
        let text = match std::fs::read(std::ffi::OsStr::from_bytes(abs)) {
            Ok(t) => t,
            Err(e) => {
                let msg = match e.raw_os_error() {
                    Some(libc::ENOENT) => "No such file".to_string(),
                    Some(n) => sys::strerror(n),
                    None => e.to_string(),
                };
                sh.berr(cmd, format!("cannot open {shown}: {msg}"));
                return None;
            }
        };
        let Ok(text) = String::from_utf8(text) else {
            sh.berr(cmd, format!("{shown}: not valid UTF-8"));
            return None;
        };
        self.compile(sh, path, &text)
    }

    /// Compiles `text`, reporting a syntax error with `path`.
    fn compile(&self, sh: &Shell, path: &[u8], text: &str) -> Option<AST> {
        match self.engine().compile(text) {
            Ok(a) => Some(a),
            Err(e) => {
                sh.error(format!("{}: {e}", String::from_utf8_lossy(path)));
                None
            }
        }
    }

    /// `plugin run`: runs `script` once, outside any plugin: nothing it
    /// registers would outlive it, so registering is an error (`register`).
    /// `argv` is in its scope, and the value of its last statement, if an
    /// integer or a boolean, is the status, as for a built-in. Its imports
    /// are read again for each run, without disturbing the plugins' modules.
    pub fn run(&self, sh: &mut Shell, cmd: &[u8], script: Script, argv: &[Vec<u8>]) -> ExecResult {
        let (shown, abs, ast) = match script {
            Script::File { path, abs } => (path, Some(abs), self.compile_file(sh, cmd, path, abs)),
            Script::Code(code) => match std::str::from_utf8(code) {
                Ok(code) => (&b"-c"[..], None, self.compile(sh, b"-c", code)),
                Err(_) => {
                    sh.berr(cmd, "-c: not valid UTF-8");
                    return Ok(1);
                }
            },
        };
        let Some(mut ast) = ast else {
            return Ok(1);
        };
        if let Some(abs) = abs {
            // For `import` (`Resolver`).
            ast.set_source(to_str(abs));
        }
        let mut scope = Scope::new();
        scope.push(
            "argv",
            argv.iter().map(|a| Dynamic::from(to_str(a))).collect::<rhai::Array>(),
        );
        let modules = self.modules.take();
        let loads = self.next_id.get();
        let r = enter(sh, 0, || self.engine().eval_ast_with_scope::<Dynamic>(&mut scope, &ast));
        // (A plugin loaded meanwhile emptied the modules, which must stay
        // so.)
        if self.next_id.get() == loads {
            self.modules.replace(modules);
        }
        match r? {
            Ok(v) => Ok(match v.as_bool() {
                Ok(b) => !b as i32,
                Err(_) => v.as_int().map_or(0, |n| (n & 0xff) as i32),
            }),
            Err(e) => match thrown(&e) {
                Some(msg) => {
                    sh.error(format!(
                        "{}: {}",
                        String::from_utf8_lossy(shown),
                        String::from_utf8_lossy(&msg)
                    ));
                    Ok(1)
                }
                None => Ok(Self::report(sh, shown, &e)),
            },
        }
    }

    fn remove(&self, id: u32) {
        let dir = self
            .plugins
            .borrow()
            .iter()
            .find(|p| p.id == id && !p.dir.is_empty() && p.abs == p.dir)
            .map(|p| p.dir.clone());
        self.plugins.borrow_mut().retain(|p| p.id != id);
        self.hooks.borrow_mut().retain(|h| h.1.plugin != id);
        self.completers.borrow_mut().retain(|c| c.1.plugin != id);
        self.builtins.borrow_mut().retain(|b| b.1.plugin != id);
        self.widgets.borrow_mut().retain(|w| w.1.plugin != id);
        self.values.borrow_mut().remove_plugin(id);
        if let Some(dir) = dir {
            self.modules.borrow_mut().retain(|path, _| {
                !(path == &dir
                    || (dir == b"/" && path.starts_with(b"/"))
                    || (path.starts_with(&dir) && path.get(dir.len()) == Some(&b'/')))
            });
        }
    }

    /// Unloads a plugin by name. Returns false if it isn't loaded.
    pub fn unload(&self, name: &[u8]) -> bool {
        self.unload_if(|p| p.name == name)
    }

    /// Unloads the plugin at `abs` (an absolute path), if it is loaded.
    pub fn unload_path(&self, abs: &[u8]) -> bool {
        self.unload_if(|p| p.abs == abs)
    }

    fn unload_if(&self, pred: impl Fn(&Plugin) -> bool) -> bool {
        let id = self.plugins.borrow().iter().find(|p| pred(p)).map(|p| p.id);
        match id {
            Some(id) => {
                self.remove(id);
                true
            }
            None => false,
        }
    }

    /// Runs the hooks of one kind. A failing hook is reported and the
    /// others still run. `$?` is kept.
    pub fn run_hooks(&self, sh: &mut Shell, kind: HookKind, args: &[HookArg]) -> Result<(), Flow> {
        self.run_hooks_of(sh, kind, args, None)
    }

    /// Runs the hooks of one kind that the plugin `name` registered.
    pub fn run_plugin_hooks(&self, sh: &mut Shell, kind: HookKind, name: &[u8]) -> Result<(), Flow> {
        let id = self.plugins.borrow().iter().find(|p| p.name == name).map(|p| p.id);
        match id {
            Some(id) => self.run_hooks_of(sh, kind, &[], Some(id)),
            None => Ok(()),
        }
    }

    /// Runs the hooks of one kind, of all plugins or of the plugin `only`.
    fn run_hooks_of(&self, sh: &mut Shell, kind: HookKind, args: &[HookArg], only: Option<u32>) -> Result<(), Flow> {
        if self.running.borrow().contains(&kind) {
            return Ok(());
        }
        let hooks: Vec<Callback> = self
            .hooks
            .borrow()
            .iter()
            .filter(|h| h.0 == kind && only.is_none_or(|id| h.1.plugin == id))
            .map(|h| h.1.clone())
            .collect();
        if hooks.is_empty() {
            return Ok(());
        }
        let args: Vec<Dynamic> = (args.iter())
            .map(|a| match *a {
                HookArg::Text(t) => to_str(t).into(),
                HookArg::Int(n) => (n as rhai::INT).into(),
            })
            .collect();
        let kinds = [kind];
        self.running.borrow_mut().push(kind);
        let _running = RunningGuard {
            running: &self.running,
            kinds: &kinds,
        };
        let _deadline = matches!(kind, HookKind::Precmd | HookKind::Preexec | HookKind::Chpwd)
            .then(|| DeadlineGuard::push(HOOK_BUDGET));
        let saved = sh.last_status;
        let mut result = Ok(());
        for h in hooks {
            let r = enter(sh, h.plugin, || {
                h.f.call::<Dynamic>(self.engine(), &h.ast, args.clone())
            });
            match r {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    if Self::report(sh, &h.path, &e) != 1 {
                        break;
                    }
                }
                Err(flow) => {
                    result = Err(flow);
                    break;
                }
            }
        }
        sh.last_status = saved;
        result
    }

    /// Runs the `command-not-found` hooks for `argv`. Each hook receives
    /// `argv` as an array of strings; the first hook returning an integer or
    /// boolean handles the command (suppressing the default `not found`
    /// message) and sets its exit status. Returning `()` leaves it to later
    /// hooks and the default handler.
    pub fn command_not_found(&self, sh: &mut Shell, argv: &[Vec<u8>]) -> Result<Option<i32>, Flow> {
        if self.running.borrow().contains(&HookKind::CommandNotFound) {
            return Ok(None);
        }
        let hooks = self.hooks_of(HookKind::CommandNotFound);
        if hooks.is_empty() {
            return Ok(None);
        }
        let kinds = [HookKind::CommandNotFound];
        self.running.borrow_mut().push(HookKind::CommandNotFound);
        let _running = RunningGuard {
            running: &self.running,
            kinds: &kinds,
        };
        let args: rhai::Array = argv.iter().map(|a| to_str(a).into()).collect();
        let saved = sh.last_status;
        for h in hooks {
            let r = enter(sh, h.plugin, || {
                h.f.call::<Dynamic>(self.engine(), &h.ast, (args.clone(),))
            });
            match r {
                Ok(Ok(v)) if v.is_unit() => {}
                Ok(Ok(v)) => match builtin_status(v) {
                    Ok(status) => return Ok(Some(status)),
                    Err(msg) => sh.error(format!("{}: {msg}", String::from_utf8_lossy(&h.path))),
                },
                Ok(Err(e)) => {
                    let status = Self::report(sh, &h.path, &e);
                    if status != 1 {
                        sh.last_status = saved;
                        return Ok(Some(status));
                    }
                }
                Err(flow) => {
                    sh.last_status = saved;
                    return Err(flow);
                }
            }
        }
        sh.last_status = saved;
        Ok(None)
    }

    /// Whether an extension registered a hook of this kind.
    pub fn has_hooks(&self, kind: HookKind) -> bool {
        self.hooks.borrow().iter().any(|h| h.0 == kind)
    }

    /// The hooks of one kind, in the order they were registered.
    fn hooks_of(&self, kind: HookKind) -> Vec<Callback> {
        (self.hooks.borrow().iter())
            .filter(|h| h.0 == kind)
            .map(|h| h.1.clone())
            .collect()
    }

    /// Builds the `PS1` prompt, and with `right` the right prompt
    /// (`RPROMPT`), or returns `None` if no extension has a `prompt-vars`
    /// or `prompt-rewrite` hook and no plugin a `prompt-vars.lsh`.
    ///
    /// In this order: the `prompt-vars` hooks and files set variables
    /// (`prompt_vars`); the `prompt-rewrite` hooks, which see them, give
    /// the prompt (`prompt_from`), or else `PS1` is expanded with them;
    /// then the variables that the first step changed are put back. Each
    /// hook and file sees the `$?` of the last command, which is kept.
    pub fn prompt(&self, sh: &mut Shell, right: bool) -> Result<Option<(Prompt, Option<Prompt>)>, Flow> {
        let kinds = [HookKind::PromptVars, HookKind::PromptRewrite];
        if self.running.borrow().iter().any(|k| kinds.contains(k)) {
            return Ok(None);
        }
        let rewrite = self.hooks_of(HookKind::PromptRewrite);
        let vars = self.hooks.borrow().iter().any(|h| h.0 == HookKind::PromptVars)
            || self.plugins.borrow().iter().any(|p| p.prompt_vars.is_some());
        if rewrite.is_empty() && !vars {
            return Ok(None);
        }
        self.running.borrow_mut().extend(kinds);
        let _running = RunningGuard {
            running: &self.running,
            kinds: &kinds,
        };
        let _deadline = DeadlineGuard::push(HOOK_BUDGET);
        let saved = sh.last_status;
        let saved_lineno = sh.lineno;
        // Only the changes made by `prompt-vars` are undone: what a
        // `prompt-rewrite` hook sets stays, as it did before there were
        // prompt variables.
        let (result, changed) = match vars {
            false => (Ok(()), Vec::new()),
            true => {
                let snapshot = sh.vars.snapshot();
                // Put back below, so not traced.
                let trace = sh.vartrace.take();
                let r = self.prompt_vars(sh, saved);
                sh.vartrace = trace;
                (r, sh.vars.changes_since(&snapshot))
            }
        };
        let result = result.and_then(|()| {
            let text = self.prompt_from(sh, &rewrite, saved)?;
            sh.last_status = saved;
            let left = match text {
                Some(text) => sh.percent_expand_prompt(text),
                None => sh.prompt(b"PS1"),
            };
            Ok(Some((left, right.then(|| sh.right_prompt(false)).flatten())))
        });
        for (name, var) in changed {
            sh.restore_var(name, var);
        }
        sh.last_status = saved;
        sh.lineno = saved_lineno;
        result
    }

    /// Runs the `prompt-vars` hooks and `prompt-vars.lsh` files, plugin by
    /// plugin in the order they were loaded (a plugin's hooks before its
    /// file), so that each sees and can override the variables of the
    /// ones before it. A hook returns a map of variables to set (`()` as a
    /// value unsets one), or `()`. Errors are reported and the rest still
    /// run. `saved` is `$?`, which each sees.
    fn prompt_vars(&self, sh: &mut Shell, saved: i32) -> Result<(), Flow> {
        let plugins: Vec<_> = (self.plugins.borrow().iter())
            .map(|p| {
                (
                    p.id,
                    p.dir.clone(),
                    p.name.clone(),
                    p.prompt_vars.clone(),
                    p.options.clone(),
                )
            })
            .collect();
        let hooks = self.hooks_of(HookKind::PromptVars);
        for (id, dir, name, file, options) in plugins {
            for h in hooks.iter().filter(|h| h.plugin == id) {
                sh.last_status = saved;
                let r = enter(sh, h.plugin, || h.f.call::<Dynamic>(self.engine(), &h.ast, ()))?;
                match r {
                    Ok(v) => set_prompt_vars(sh, &h.path, v),
                    Err(e) => {
                        if Self::report(sh, &h.path, &e) != 1 {
                            return Ok(());
                        }
                    }
                }
            }
            if let Some(file) = file {
                sh.last_status = saved;
                let r = super::with_plugin_vars(sh, &dir, &name, &options, |sh| {
                    crate::builtins::misc::dot(sh, &[b".".to_vec(), file])
                });
                match r {
                    Err(Flow::Exit(n)) => return Err(Flow::Exit(n)),
                    // Ctrl-C stops the rest, as it would a list of commands.
                    _ if signals::is_pending(libc::SIGINT) => return Ok(()),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// The prompt that the `prompt-rewrite` hooks `hooks` give, trying the
    /// last first, or `None` for `PS1`. A hook that returns `()` or fails
    /// (which is reported) leaves it to the ones before it. A hook that
    /// takes an argument is given the prompt of the ones before it (or
    /// `PS1`, parameter-expanded). `saved` is `$?`, which each hook sees.
    fn prompt_from(&self, sh: &mut Shell, hooks: &[Callback], saved: i32) -> Result<Option<Vec<u8>>, Flow> {
        for (i, h) in hooks.iter().enumerate().rev() {
            // What this hook returns replaces the earlier hooks' prompt,
            // and `()` keeps it.
            let prev = match h.takes_arg {
                false => None,
                true => Some(match self.prompt_from(sh, &hooks[..i], saved)? {
                    Some(p) => p,
                    None => {
                        sh.last_status = saved;
                        sh.param_expand_prompt(b"PS1")
                    }
                }),
            };
            let args: Vec<Dynamic> = prev.iter().map(|p| to_str(p).into()).collect();
            sh.last_status = saved;
            let r = enter(sh, h.plugin, || h.f.call::<Dynamic>(self.engine(), &h.ast, args))?;
            match r {
                Ok(v) if v.is_string() => {
                    return Ok(Some(to_bytes(&v.into_immutable_string().unwrap_or_default())));
                }
                Ok(v) if v.is_unit() => {}
                Ok(v) => {
                    let msg = format!("prompt-rewrite hook returned {}, not a string", v.type_name());
                    sh.error(format!("{}: {msg}", String::from_utf8_lossy(&h.path)));
                }
                Err(e) => {
                    if Self::report(sh, &h.path, &e) != 1 {
                        return Ok(prev);
                    }
                }
            }
            if prev.is_some() {
                return Ok(prev);
            }
        }
        Ok(None)
    }

    /// Whether an extension registered the built-in `name`.
    pub fn has_builtin(&self, name: &[u8]) -> bool {
        self.builtins.borrow().iter().any(|b| b.0 == name)
    }

    /// The names of the extensions' built-ins.
    pub fn builtin_names(&self) -> Vec<Vec<u8>> {
        self.builtins.borrow().iter().map(|b| b.0.clone()).collect()
    }

    /// The name of the plugin whose extension registered the built-in
    /// `name`.
    pub fn builtin_plugin(&self, name: &[u8]) -> Option<Vec<u8>> {
        let id = self.builtins.borrow().iter().find(|b| b.0 == name)?.1.plugin;
        self.plugins
            .borrow()
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
    }

    /// Runs the extension's built-in `argv[0]`, which is given `argv` as an
    /// array. A string thrown (or an error from an `sh` function) is
    /// reported as the built-in's, `name: message`, and other errors with
    /// the extension's file and position; either way the status is 1.
    pub fn run_builtin(&self, sh: &mut Shell, argv: &[Vec<u8>]) -> ExecResult {
        let found = self
            .builtins
            .borrow()
            .iter()
            .find(|b| b.0 == argv[0])
            .map(|b| b.1.clone());
        let Some(cb) = found else {
            sh.berr(&argv[0], "not found");
            return Ok(127);
        };
        let args: rhai::Array = argv.iter().map(|a| to_str(a).into()).collect();
        let r = enter(sh, cb.plugin, || cb.f.call::<Dynamic>(self.engine(), &cb.ast, (args,)))?;
        match r {
            Ok(v) => Ok(builtin_status(v).unwrap_or_else(|msg| {
                sh.error(format!("{}: {msg}", String::from_utf8_lossy(&cb.path)));
                1
            })),
            Err(e) => match thrown(&e) {
                Some(msg) => {
                    sh.berr(&argv[0], String::from_utf8_lossy(&msg));
                    Ok(1)
                }
                None => Ok(Self::report(sh, &cb.path, &e)),
            },
        }
    }

    /// The commands that have completers.
    pub fn completer_names(&self) -> Vec<Vec<u8>> {
        self.completers.borrow().iter().map(|c| c.0.clone()).collect()
    }

    /// The commands that have completers, each with the name of the plugin
    /// whose extension registered it.
    pub fn completers(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let plugins = self.plugins.borrow();
        let plugin = |id| {
            plugins
                .iter()
                .find(|p| p.id == id)
                .map_or_else(Vec::new, |p| p.name.clone())
        };
        self.completers
            .borrow()
            .iter()
            .map(|c| (c.0.clone(), plugin(c.1.plugin)))
            .collect()
    }

    /// Runs the completer for `words[0]`, or else the default completer, if
    /// there is one, with the words of the command and the index of the one
    /// being completed. A completer may hand the line over to the completer
    /// of another command (`git annex` to that of `git-annex`), which runs
    /// in the same time budget. An error is reported on a line of its own,
    /// below the command line in an interactive shell. `$?` is kept.
    pub fn complete(&self, sh: &mut Shell, words: &[Vec<u8>], index: usize) -> Result<Completion, Flow> {
        let saved = sh.last_status;
        let _deadline = DeadlineGuard::push(COMPLETE_BUDGET);
        let r = self.complete_chain(sh, words.to_vec(), index);
        sh.last_status = saved;
        r
    }

    fn complete_chain(&self, sh: &mut Shell, mut words: Vec<Vec<u8>>, mut index: usize) -> Result<Completion, Flow> {
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let mut cwd = None;
        let r = loop {
            let cb = {
                let completers = self.completers.borrow();
                let find = |name: &[u8]| completers.iter().find(|c| c.0 == name);
                match find(&words[0]).or_else(|| find(DEFAULT_COMPLETER)) {
                    Some(c) => c.1.clone(),
                    None if cwd.is_some() => break Ok(files(sh, &words[index])),
                    None => break Ok(Completion::Default),
                }
            };
            let array: rhai::Array = words.iter().map(|w| to_str(w).into()).collect();
            let args = (array, index as i64);
            let r = match enter(sh, cb.plugin, || cb.f.call::<Dynamic>(self.engine(), &cb.ast, args)) {
                Ok(r) => r,
                Err(flow) => break Err(flow),
            };
            seen.push(words[0].clone());
            let r = r.and_then(|r| answer(r, &words[index])).and_then(|a| match a {
                Answer::Delegate { words: w, .. } if seen.contains(&w[0]) || seen.len() > MAX_DELEGATIONS => {
                    error(format!("delegates to {} in a loop", to_str(&w[0])))
                }
                a => Ok(a),
            });
            match r {
                Ok(Answer::Candidates(Some((prefix, c)))) => break Ok(Completion::Candidates(prefix, c)),
                // luish's filenames would be those of the shell's directory.
                Ok(Answer::Candidates(None)) if cwd.is_some() => break Ok(files(sh, &words[index])),
                Ok(Answer::Candidates(None)) => break Ok(Completion::Default),
                Ok(Answer::Delegate {
                    words: w,
                    index: i,
                    dir,
                }) => {
                    if let Some(dir) = dir {
                        if cwd.is_none() {
                            cwd = Some(Cwd::save(sh));
                        }
                        if !Cwd::enter(sh, &dir) {
                            break Ok(Completion::Candidates(0, Vec::new()));
                        }
                    }
                    (words, index) = (w, i);
                }
                Err(e) => {
                    // Below the command line (not for `__luish_internal
                    // complete` in a script).
                    if sh.opt(crate::options::Opt::Interactive) {
                        sys::write_all(2, b"\n");
                    }
                    Self::report(sh, &cb.path, &e);
                    break Ok(Completion::Failed);
                }
            }
        };
        if let Some(c) = cwd {
            c.restore(sh);
        }
        r
    }

    pub fn has_widget(&self, name: &[u8]) -> bool {
        self.widgets.borrow().iter().any(|w| w.0 == name)
    }

    pub fn widget_names(&self) -> Vec<Vec<u8>> {
        self.widgets.borrow().iter().map(|w| w.0.clone()).collect()
    }

    /// Runs the custom line-editor widget `name` on `(line, pos)`.
    /// An error is reported below the command line, leaving the buffer
    /// unchanged. `$?` is kept.
    pub fn run_widget(&self, sh: &mut Shell, name: &[u8], line: &str, pos: usize) -> Result<Option<Edit>, Flow> {
        let Some(cb) = self.widgets.borrow().iter().find(|w| w.0 == name).map(|w| w.1.clone()) else {
            return Ok(None);
        };
        let saved = sh.last_status;
        let _deadline = DeadlineGuard::push(HOOK_BUDGET);
        let args: Vec<Dynamic> = if cb.takes_arg {
            let mut m = rhai::Map::new();
            m.insert("buffer".into(), line.to_owned().into());
            m.insert("cursor".into(), (line[..pos].chars().count() as i64).into());
            vec![m.into()]
        } else {
            Vec::new()
        };
        let r = enter(sh, cb.plugin, || cb.f.call::<Dynamic>(self.engine(), &cb.ast, args));
        sh.last_status = saved;
        match r?.and_then(|v| widget_edit(v, line, pos)) {
            Ok(edit) => Ok(edit),
            Err(e) => {
                if sh.opt(crate::options::Opt::Interactive) {
                    sys::write_all(2, b"\n");
                }
                Self::report(sh, &cb.path, &e);
                Ok(sh.opt(crate::options::Opt::Interactive).then(|| Edit {
                    range: pos..pos,
                    text: String::new(),
                    pos,
                }))
            }
        }
    }
}

/// Converts a character index (clamped to `0..=s.chars().count()`) to a
/// UTF-8 byte offset in `s`.
fn char_to_byte(s: &str, idx: i64) -> usize {
    if idx <= 0 {
        return 0;
    }
    s.char_indices().nth(idx as usize).map_or(s.len(), |(byte, _)| byte)
}

/// Interprets what a custom line-editor widget returned (`()`, a string, or
/// a map with optional `buffer`/`insert` and `cursor`) as an [`Edit`].
fn widget_edit(r: Dynamic, line: &str, pos: usize) -> RhaiResult<Option<Edit>> {
    if r.is_unit() {
        return Ok(None);
    }
    if let Ok(s) = r.clone().into_immutable_string() {
        let text = s.into_owned();
        let new_pos = text.len();
        return Ok(Some(Edit {
            range: 0..line.len(),
            text,
            pos: new_pos,
        }));
    }
    let Some(map) = r.try_cast::<rhai::Map>() else {
        return error("a widget must return a string, a map or ()");
    };
    let mut buffer: Option<String> = None;
    let mut insert: Option<String> = None;
    let mut cursor: Option<i64> = None;
    for (k, v) in map {
        match k.as_str() {
            "buffer" => {
                let Ok(s) = v.into_immutable_string() else {
                    return error("widget: buffer must be a string");
                };
                buffer = Some(s.into_owned());
            }
            "insert" => {
                let Ok(s) = v.into_immutable_string() else {
                    return error("widget: insert must be a string");
                };
                insert = Some(s.into_owned());
            }
            "cursor" => {
                let Ok(n) = v.as_int() else {
                    return error("widget: cursor must be an integer");
                };
                cursor = Some(n);
            }
            other => return error(format!("widget: unknown key: {other}")),
        }
    }
    if buffer.is_some() && insert.is_some() {
        return error("widget: cannot set both buffer and insert");
    }
    if let Some(text) = buffer {
        let new_pos = cursor.map_or(text.len(), |c| char_to_byte(&text, c));
        return Ok(Some(Edit {
            range: 0..line.len(),
            text,
            pos: new_pos,
        }));
    }
    if let Some(text) = insert {
        let new_pos = match cursor {
            None => pos + text.len(),
            Some(c) => {
                let mut full = String::with_capacity(line.len() + text.len());
                full.push_str(&line[..pos]);
                full.push_str(&text);
                full.push_str(&line[pos..]);
                char_to_byte(&full, c)
            }
        };
        return Ok(Some(Edit {
            range: pos..pos,
            text,
            pos: new_pos,
        }));
    }
    if let Some(c) = cursor {
        return Ok(Some(Edit {
            range: pos..pos,
            text: String::new(),
            pos: char_to_byte(line, c),
        }));
    }
    Ok(None)
}

/// The files that complete `word` in the current directory (or under `~` /
/// `~user`), with a `/` after the name of a directory, for a completer that
/// was handed the line over in another directory and answered `()`. Names
/// that start with `.` only if the word does, as luish completes filenames.
fn files(sh: &Shell, word: &[u8]) -> Completion {
    let slash = word.iter().rposition(|&c| c == b'/').map_or(0, |k| k + 1);
    let (dir, rest): (Vec<u8>, &[u8]) = if word.starts_with(b"~") {
        let Some(first_slash) = word.iter().position(|&c| c == b'/') else {
            let candidates = sys::user_names()
                .into_iter()
                .map(|u| {
                    let value = [&b"~"[..], &u, b"/"].concat();
                    Candidate {
                        display: Some(value[..value.len() - 1].to_vec()),
                        suffix: Suffix::None,
                        kind: CandidateKind::Dir,
                        ..Candidate::word(&value)
                    }
                })
                .collect();
            return Completion::Candidates(0, candidates);
        };
        let user = &word[1..first_slash];
        let home = if user.is_empty() {
            sh.get_var(b"HOME")
        } else {
            sys::home_dir(user)
        };
        let Some(home) = home.filter(|h| !h.is_empty()) else {
            return Completion::Candidates(0, Vec::new());
        };
        let sub = &word[first_slash + 1..slash];
        let dir = if sub.is_empty() {
            home
        } else {
            [home.as_slice(), b"/", sub].concat()
        };
        (dir, &word[slash..])
    } else {
        let (dir, rest) = word.split_at(slash);
        (if dir.is_empty() { b".".to_vec() } else { dir.to_vec() }, rest)
    };
    let mut pattern = Vec::new();
    for &c in rest {
        if b"\\*?[]{}()<>|#^~,!".contains(&c) {
            pattern.push(b'\\');
        }
        pattern.push(c);
    }
    pattern.extend_from_slice(if rest.starts_with(b".") { b"*(D-M)" } else { b"*(-M)" });
    let names = crate::expand::glob::glob_in(&dir, &pattern, DEADLINE.get()).unwrap_or_default();
    let candidates = names
        .iter()
        .map(|n| {
            let mut c = Candidate::word(n);
            if n.ends_with(b"/") {
                c.suffix = Suffix::None;
                c.kind = CandidateKind::Dir;
            }
            c
        })
        .collect();
    Completion::Candidates(slash, candidates)
}

/// The current directory before a completer that was handed the line over
/// ran in another (`dir`), to go back to: the directory itself, open, and
/// the logical name that `cd` keeps.
struct Cwd {
    fd: Option<i32>,
    curdir: Option<Vec<u8>>,
}

impl Cwd {
    fn save(sh: &Shell) -> Cwd {
        Cwd {
            fd: sys::open(b".", libc::O_RDONLY | libc::O_DIRECTORY, 0).ok(),
            curdir: sh.curdir.clone(),
        }
    }

    /// Makes `dir` (relative to the current directory) the current
    /// directory, if it can.
    fn enter(sh: &mut Shell, dir: &[u8]) -> bool {
        let abs = if dir.starts_with(b"/") {
            crate::builtins::cd::canonicalize(dir)
        } else {
            let cwd = sh.curdir.clone().or_else(sys::getcwd).unwrap_or_else(|| b"/".to_vec());
            crate::builtins::cd::canonicalize(&[cwd.as_slice(), b"/", dir].concat())
        };
        if sys::chdir(&abs).is_err() {
            return false;
        }
        sh.curdir = Some(abs);
        true
    }

    fn restore(mut self, sh: &mut Shell) {
        self.restore_cwd();
        sh.curdir = self.curdir.take();
    }

    fn restore_cwd(&mut self) {
        match self.fd.take() {
            Some(fd) => {
                let _ = sys::fchdir(fd);
                sys::close(fd);
            }
            None => {
                if let Some(d) = &self.curdir {
                    let _ = sys::chdir(d);
                }
            }
        }
    }
}

impl Drop for Cwd {
    fn drop(&mut self) {
        if self.fd.is_some() {
            self.restore_cwd();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a script might return from a completer.
    fn values() -> Vec<Dynamic> {
        let map = |pairs: &[(&str, Dynamic)]| -> Dynamic {
            let mut m = rhai::Map::new();
            for (k, v) in pairs {
                m.insert((*k).into(), v.clone());
            }
            m.into()
        };
        let strs: Dynamic = vec![Dynamic::from("a"), Dynamic::from("")].into();
        let odd: Dynamic = vec![
            Dynamic::from(1_i64),
            Dynamic::UNIT,
            Dynamic::from(true),
            Dynamic::from(1.5_f64),
        ]
        .into();
        let cand = |v: Dynamic, d: Dynamic, s: Dynamic| -> Dynamic { map(&[("value", v), ("desc", d), ("suffix", s)]) };
        let mut out = vec![
            Dynamic::UNIT,
            Dynamic::from(1_i64),
            Dynamic::from("a"),
            Dynamic::from('c'),
            Dynamic::from(true),
            strs.clone(),
            odd.clone(),
            vec![map(&[]), map(&[("value", "x".into())]), map(&[("value", 1_i64.into())])].into(),
            vec![cand("v".into(), "d".into(), "]}".into())].into(),
            vec![cand("v".into(), 1_i64.into(), "".into())].into(),
            vec![cand("v".into(), Dynamic::UNIT, 2_i64.into())].into(),
            map(&[]),
        ];
        for prefix in [
            Dynamic::from(""),
            "a".into(),
            "--x=".into(),
            "\u{10FF80}".into(),
            1_i64.into(),
            Dynamic::UNIT,
        ] {
            for list in [Dynamic::UNIT, strs.clone(), odd.clone(), 1_i64.into()] {
                out.push(map(&[("prefix", prefix.clone()), ("candidates", list)]));
            }
            out.push(map(&[("prefix", prefix)]));
        }
        out
    }

    #[test]
    fn completer_results_never_panic() {
        let words: [&[u8]; 5] = [b"", b"a", b"--x=1", b"\xff", b"\xf4\x8f\xbe\x80"];
        for v in values() {
            for w in words {
                let _ = candidates(v.clone(), w);
            }
        }
    }

    #[test]
    fn completer_prefix_must_begin_the_word() {
        let mut m = rhai::Map::new();
        m.insert("prefix".into(), "zz".into());
        assert!(candidates(m.into(), b"a").is_err());
        let mut m = rhai::Map::new();
        m.insert("prefix".into(), "a".into());
        m.insert("candidates".into(), vec![Dynamic::from("ab")].into());
        let (n, c) = candidates(m.into(), b"ab").unwrap().unwrap();
        assert_eq!((n, c.len()), (1, 1));
    }

    #[test]
    fn candidate_display_and_kind() {
        let mk = |pairs: &[(&str, Dynamic)]| -> Dynamic {
            let mut m = rhai::Map::new();
            for (k, v) in pairs {
                m.insert((*k).into(), v.clone());
            }
            m.into()
        };
        let list: Dynamic = vec![
            mk(&[
                ("value", "dir/".into()),
                ("display", "dir/".into()),
                ("kind", "dir".into()),
            ]),
            mk(&[
                ("value", "bin/app".into()),
                ("display", "app".into()),
                ("kind", "executable".into()),
            ]),
            mk(&[("value", "note".into()), ("kind", "plain".into())]),
        ]
        .into();
        let (_, cands) = candidates(list, b"").unwrap().unwrap();
        assert_eq!(cands.len(), 3);
        assert_eq!(cands[0].display.as_deref(), Some(&b"dir/"[..]));
        assert_eq!(cands[0].kind, CandidateKind::Dir);
        assert_eq!(cands[1].display.as_deref(), Some(&b"app"[..]));
        assert_eq!(cands[1].kind, CandidateKind::Exec);
        assert_eq!(cands[2].display, None);
        assert_eq!(cands[2].kind, CandidateKind::Plain);

        let bad_kind: Dynamic = vec![mk(&[("value", "x".into()), ("kind", "bogus".into())])].into();
        assert!(candidates(bad_kind, b"").is_err());
        let bad_disp: Dynamic = vec![mk(&[("value", "x".into()), ("display", 1_i64.into())])].into();
        assert!(candidates(bad_disp, b"").is_err());
    }

    #[test]
    fn deadline_stops_blocking_capture() {
        let mut sh = Shell::new();
        sh.set_var(b"PATH", b"/usr/bin:/bin".to_vec()).unwrap();
        let start = Instant::now();
        let _guard = DeadlineGuard::push(Duration::from_millis(120));
        let res = super::super::capture_argv(
            &mut sh,
            &[b"sleep".to_vec(), b"30".to_vec()],
            super::super::Stderr::Discard,
        );
        assert_eq!(res, Err(TIMEOUT));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn per_call_timeout_returns_124_and_outer_deadline_wins() {
        let mut sh = Shell::new();
        sh.set_var(b"PATH", b"/usr/bin:/bin".to_vec()).unwrap();
        // Per-call timeout without outer deadline returns 124 (even if child closes stdout).
        let start = Instant::now();
        let (status, _, _) = super::super::capture_argv_opts(
            &mut sh,
            &[
                b"sh".to_vec(),
                b"-c".to_vec(),
                b"exec >/dev/null 2>&1; sleep 30".to_vec(),
            ],
            super::super::CaptureSpec {
                env: &[],
                stderr: super::super::Stderr::Discard,
                timeout: Some(Duration::from_millis(100)),
                cwd: None,
                stdin: None,
            },
        )
        .unwrap();
        assert_eq!(status, super::super::TIMEOUT_STATUS);
        assert!(start.elapsed() < Duration::from_secs(2));
        // Outer deadline shorter than per-call timeout still aborts with TIMEOUT.
        let _guard = DeadlineGuard::push(Duration::from_millis(100));
        let res = super::super::capture_argv_opts(
            &mut sh,
            &[b"sleep".to_vec(), b"30".to_vec()],
            super::super::CaptureSpec {
                env: &[],
                stderr: super::super::Stderr::Discard,
                timeout: Some(Duration::from_secs(10)),
                cwd: None,
                stdin: None,
            },
        );
        assert_eq!(res, Err(TIMEOUT));
        // `sh::capture_sh` also enforces the active deadline after stdout closes.
        let _guard2 = DeadlineGuard::push(Duration::from_millis(100));
        let res = super::super::capture(&mut sh, b"exec >/dev/null 2>&1; sleep 30");
        assert_eq!(res, Err(TIMEOUT));
    }

    #[test]
    fn rss_limit_stops_rhai_loop() {
        let engine = new_engine();
        let prev = RSS_LIMIT.replace(Some(0));
        let err = engine
            .eval::<()>("let n = 0; for i in 0..1000 { n += i; }")
            .unwrap_err();
        RSS_LIMIT.set(prev);
        assert_eq!(stopped(&err).as_deref(), Some(MEMORY_EXCEEDED));
    }

    #[test]
    fn nested_enter_via_with_shell_keeps_outer_rss_limit() {
        let mut sh = Shell::new();
        let seen = enter(&mut sh, 1, || {
            RSS_LIMIT.set(Some(42));
            with_shell(|inner_sh| {
                let inner_limit = enter(inner_sh, 2, || RSS_LIMIT.get()).unwrap();
                Ok(inner_limit)
            })
            .unwrap()
        })
        .unwrap();
        assert_eq!(seen, Some(42));
        assert_eq!(RSS_LIMIT.get(), None);
    }

    #[test]
    fn widget_edit_shapes_and_utf8() {
        let engine = new_engine();
        let eval = |code: &str| engine.eval::<Dynamic>(code).unwrap();

        assert_eq!(widget_edit(eval("()"), "hello", 2).unwrap(), None);
        assert_eq!(widget_edit(eval("#{}"), "hello", 2).unwrap(), None);

        // String replaces whole buffer, cursor at end.
        assert_eq!(
            widget_edit(eval(r#""sudo hi""#), "hi", 1).unwrap(),
            Some(Edit {
                range: 0..2,
                text: "sudo hi".into(),
                pos: 7,
            })
        );

        // Multibyte UTF-8 cursor index is measured in chars and clamped.
        assert_eq!(
            widget_edit(eval(r#"#{buffer: "aé🚀z", cursor: 2}"#), "x", 0).unwrap(),
            Some(Edit {
                range: 0..1,
                text: "aé🚀z".into(),
                pos: "aé".len(),
            })
        );
        assert_eq!(
            widget_edit(eval(r#"#{buffer: "aé", cursor: -5}"#), "x", 0).unwrap(),
            Some(Edit {
                range: 0..1,
                text: "aé".into(),
                pos: 0,
            })
        );
        assert_eq!(
            widget_edit(eval(r#"#{buffer: "aé", cursor: 99}"#), "x", 0).unwrap(),
            Some(Edit {
                range: 0..1,
                text: "aé".into(),
                pos: "aé".len(),
            })
        );

        // Insert at cursor, with default and explicit cursor.
        assert_eq!(
            widget_edit(eval(r#"#{insert: "é"}"#), "ab", 1).unwrap(),
            Some(Edit {
                range: 1..1,
                text: "é".into(),
                pos: 1 + "é".len(),
            })
        );
        assert_eq!(
            widget_edit(eval(r#"#{insert: "é", cursor: 1}"#), "ab", 1).unwrap(),
            Some(Edit {
                range: 1..1,
                text: "é".into(),
                pos: 1,
            })
        );

        // Cursor-only move.
        assert_eq!(
            widget_edit(eval("#{cursor: 1}"), "aé", 3).unwrap(),
            Some(Edit {
                range: 3..3,
                text: String::new(),
                pos: 1,
            })
        );

        // Validation errors.
        assert!(widget_edit(eval("42"), "x", 0).is_err());
        assert!(widget_edit(eval(r#"#{buffer: "a", insert: "b"}"#), "x", 0).is_err());
        assert!(widget_edit(eval(r#"#{unknown: 1}"#), "x", 0).is_err());
        assert!(widget_edit(eval(r#"#{cursor: "1"}"#), "x", 0).is_err());
    }
}
