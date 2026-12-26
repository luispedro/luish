//! Plugins (DEVELOPING.md): the `plugin` built-in, which loads plugins (a
//! `.rhai` file, or a directory of Rhai and shell files), and the hooks
//! that their extensions (their Rhai code) register. Nothing here costs
//! anything until the first `plugin load`, which creates the host
//! (`Shell::plugins`); the Rhai engine waits for the first extension.

#[cfg(feature = "plugins")]
mod add;
#[cfg(feature = "plugins")]
mod autoupdate;
#[cfg(feature = "plugins")]
mod bytes;
#[cfg(feature = "plugins")]
mod capture_cache;
#[cfg(feature = "plugins")]
mod fetch;
#[cfg(feature = "plugins")]
mod fs;
#[cfg(feature = "plugins")]
pub(crate) mod json;
#[cfg(feature = "plugins")]
mod package;
#[cfg(feature = "plugins")]
mod rhai;
#[cfg(feature = "plugins")]
mod style;
#[cfg(feature = "plugins")]
pub(crate) mod toml;
#[cfg(feature = "plugins")]
mod ui;
#[cfg(feature = "plugins")]
mod value_cache;
#[cfg(feature = "plugins")]
mod vcs;

#[cfg(feature = "plugins")]
pub use rhai::Host;

use crate::interactive::Completion;
#[cfg(feature = "plugins")]
use crate::options::Opt;
use crate::prompt::Prompt;
use crate::shell::{ExecResult, Flow, Shell};

/// Without plugin support there is never a host.
#[cfg(not(feature = "plugins"))]
pub enum Host {}

#[cfg(not(feature = "plugins"))]
impl Host {
    fn command_line(&self, _: &[u8]) {
        match *self {}
    }

    fn names(&self) -> Vec<Vec<u8>> {
        match *self {}
    }

    pub fn loaded(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        match *self {}
    }

    pub fn inline(&self) -> Vec<(Vec<u8>, std::rc::Rc<str>)> {
        match *self {}
    }

    pub fn option_args(&self, _: &[u8]) -> Vec<Vec<u8>> {
        match *self {}
    }

    fn unload(&self, _: &[u8]) -> bool {
        match *self {}
    }

    fn run_hooks(&self, _: &mut Shell, _: HookKind, _: &[HookArg]) -> Result<(), Flow> {
        match *self {}
    }

    fn command_not_found(&self, _: &mut Shell, _: &[Vec<u8>]) -> Result<Option<i32>, Flow> {
        match *self {}
    }

    fn has_hooks(&self, _: HookKind) -> bool {
        match *self {}
    }

    fn prompt(&self, _: &mut Shell, _: bool) -> Result<Option<(Prompt, Option<Prompt>)>, Flow> {
        match *self {}
    }

    fn completer_names(&self) -> Vec<Vec<u8>> {
        match *self {}
    }

    fn completers(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        match *self {}
    }

    pub fn has_builtin(&self, _: &[u8]) -> bool {
        match *self {}
    }

    fn builtin_names(&self) -> Vec<Vec<u8>> {
        match *self {}
    }

    fn builtin_plugin(&self, _: &[u8]) -> Option<Vec<u8>> {
        match *self {}
    }

    fn run_builtin(&self, _: &mut Shell, _: &[Vec<u8>]) -> ExecResult {
        match *self {}
    }

    fn complete(&self, _: &mut Shell, _: &[Vec<u8>], _: usize) -> Result<Completion, Flow> {
        match *self {}
    }

    fn has_widget(&self, _: &[u8]) -> bool {
        match *self {}
    }

    fn widget_names(&self) -> Vec<Vec<u8>> {
        match *self {}
    }

    fn run_widget(
        &self,
        _: &mut Shell,
        _: &[u8],
        _: &str,
        _: usize,
    ) -> Result<Option<crate::interactive::keys::Edit>, Flow> {
        match *self {}
    }
}

/// The events that extensions can hook.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HookKind {
    /// The current directory changed (`cd`); called with the old and the
    /// new directory.
    Chpwd,
    /// Before each prompt: returns variables to set while `PS1` is
    /// expanded.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    PromptVars,
    /// Before each prompt, after `PromptVars`: returns the prompt, used
    /// instead of `PS1`.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    PromptRewrite,
    /// In interactive shells, once after the startup files of `rc.d` (or,
    /// for a plugin loaded later, right after it is loaded).
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    PostRc,
    /// In interactive shells, before each prompt (not `PS2`); called with
    /// the exit status of the last command.
    Precmd,
    /// In interactive shells, after a command is read and before it runs;
    /// called with its text.
    Preexec,
    /// When the main shell exits (not a subshell), after the `EXIT` trap;
    /// called with the exit status.
    Exit,
    /// When an external command name (without `/`) is not found in `PATH`;
    /// called with its `argv` array.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    CommandNotFound,
}

/// An argument given to the hooks.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub enum HookArg<'a> {
    Text(&'a [u8]),
    Int(i32),
}

/// Runs the `chpwd` hooks after `cd` changed the directory.
pub fn chpwd(sh: &mut Shell, old: &[u8], new: &[u8]) -> Result<(), Flow> {
    match sh.plugins.clone() {
        None => Ok(()),
        Some(host) => host.run_hooks(sh, HookKind::Chpwd, &[HookArg::Text(old), HookArg::Text(new)]),
    }
}

/// After the startup files of an interactive shell with the line editor
/// on a terminal: the automatic checks for plugin updates
/// (`auto_update.plugins`) may start a fetch in the background.
pub fn auto_update_start(sh: &mut Shell) {
    #[cfg(feature = "plugins")]
    if !sh.no_plugins {
        autoupdate::start(sh);
    }
    #[cfg(not(feature = "plugins"))]
    let _ = sh;
}

/// Before a prompt: tells of the plugin updates that the automatic checks
/// found, or asks whether to apply them.
pub fn auto_update_prompt(sh: &mut Shell) {
    #[cfg(feature = "plugins")]
    autoupdate::prompt(sh);
    #[cfg(not(feature = "plugins"))]
    let _ = sh;
}

/// Runs the `precmd` hooks before a prompt.
pub fn precmd(sh: &mut Shell) -> Result<(), Flow> {
    match sh.plugins.clone() {
        None => Ok(()),
        Some(host) => host.run_hooks(sh, HookKind::Precmd, &[HookArg::Int(sh.last_status)]),
    }
}

/// Runs the `preexec` hooks before a command read at the prompt runs, with
/// its text (without the final newline).
pub fn preexec(sh: &mut Shell, text: &[u8]) -> Result<(), Flow> {
    match sh.plugins.clone() {
        None => Ok(()),
        Some(host) => {
            let text = text.strip_suffix(b"\n").unwrap_or(text);
            host.command_line(text);
            host.run_hooks(sh, HookKind::Preexec, &[HookArg::Text(text)])
        }
    }
}

/// Whether the main shell has `exit` hooks to run, so that it must not
/// replace itself with its last command.
pub fn exit_hooks(sh: &Shell) -> bool {
    !sh.in_subshell && sh.plugins.as_ref().is_some_and(|host| host.has_hooks(HookKind::Exit))
}

/// Runs the `command-not-found` hooks for the missing command `argv`.
/// Returns `Some(status)` if a hook handled it (suppressing the default
/// `not found` message), or `None` otherwise.
pub fn command_not_found(sh: &mut Shell, argv: &[Vec<u8>]) -> Result<Option<i32>, Flow> {
    match sh.plugins.clone() {
        None => Ok(None),
        Some(host) => host.command_not_found(sh, argv),
    }
}

/// Runs the `exit` hooks as the main shell exits with `status`, which `$?`
/// also is. Returns the status to exit with, which `exit` in a hook changes.
pub fn exit(sh: &mut Shell, status: i32) -> i32 {
    let Some(host) = sh.plugins.clone() else {
        return status;
    };
    sh.last_status = status;
    match host.run_hooks(sh, HookKind::Exit, &[HookArg::Int(status)]) {
        Err(Flow::Exit(n)) => n,
        _ => status,
    }
}

/// The `PS1` prompt, built with the extensions' `prompt-vars` and
/// `prompt-rewrite` hooks and the plugins' `prompt-vars.lsh` files, and
/// with `right` the right prompt (`RPROMPT`), with the same variables; or
/// `None` if there are none.
pub fn prompt(sh: &mut Shell, right: bool) -> Result<Option<(Prompt, Option<Prompt>)>, Flow> {
    match sh.plugins.clone() {
        None => Ok(None),
        Some(host) => host.prompt(sh, right),
    }
}

/// The commands for which extensions provide completers.
pub fn completer_names(sh: &Shell) -> Vec<Vec<u8>> {
    sh.plugins.as_ref().map_or_else(Vec::new, |host| host.completer_names())
}

/// The commands for which extensions provide completers, each with the
/// name of the plugin that provides it.
pub fn completers(sh: &Shell) -> Vec<(Vec<u8>, Vec<u8>)> {
    sh.plugins.as_ref().map_or_else(Vec::new, |host| host.completers())
}

/// The names of the built-ins that extensions registered.
pub fn builtin_names(sh: &Shell) -> Vec<Vec<u8>> {
    sh.plugins.as_ref().map_or_else(Vec::new, |host| host.builtin_names())
}

/// The name of the plugin that added the built-in `name`, for `type`.
pub fn builtin_plugin(sh: &Shell, name: &[u8]) -> Option<Vec<u8>> {
    sh.plugins.as_ref()?.builtin_plugin(name)
}

/// Runs the extension's built-in `argv[0]` (see [`Shell::lookup_command`]).
pub fn run_builtin(sh: &mut Shell, argv: &[Vec<u8>]) -> ExecResult {
    match sh.plugins.clone() {
        None => Ok(127),
        Some(host) => host.run_builtin(sh, argv),
    }
}

/// Runs the completer for `words[0]`, given the words of the command and
/// the index of the one being completed.
pub fn complete(sh: &mut Shell, words: &[Vec<u8>], index: usize) -> Result<Completion, Flow> {
    match sh.plugins.clone() {
        None => Ok(Completion::Default),
        Some(host) => host.complete(sh, words, index),
    }
}

/// Whether an extension registered a custom line-editor widget named `name`.
pub fn has_widget(sh: &Shell, name: &[u8]) -> bool {
    sh.plugins.as_ref().is_some_and(|host| host.has_widget(name))
}

/// The names of the custom line-editor widgets that extensions registered.
pub fn widget_names(sh: &Shell) -> Vec<Vec<u8>> {
    sh.plugins.as_ref().map_or_else(Vec::new, |host| host.widget_names())
}

/// Runs the custom line-editor widget `name` on `(line, pos)`.
pub fn run_widget(
    sh: &mut Shell,
    name: &[u8],
    line: &str,
    pos: usize,
) -> Result<Option<crate::interactive::keys::Edit>, Flow> {
    match sh.plugins.clone() {
        None => Ok(None),
        Some(host) => host.run_widget(sh, name, line, pos),
    }
}

const USAGE: &str = "usage: plugin load NAME|PATH [OPTION=VALUE...]..., plugin load -c CODE NAME, plugin list-loaded, plugin list-available [-a], plugin unload NAME..., \
                     plugin run FILE|-c CODE [ARG...], plugin add [-y] PLUGIN [NAME], plugin sync [-q], plugin update [-q] [--offline|--reuse[=AGE]] [SOURCE...], \
                     plugin fetch [-q] [--reuse[=AGE]] [SOURCE...], plugin check [-q]";

/// The `plugin` built-in (interactive shells only, like `help`).
pub fn plugin(sh: &mut Shell, argv: &[Vec<u8>]) -> ExecResult {
    run(sh, &argv[0], &argv[1..])
}

/// `plugin load NAME|PATH [OPTION=VALUE...]...`, `plugin load -c CODE NAME`, `plugin list-loaded`, `plugin list-available
/// [-a]`, `plugin unload NAME...`, `plugin run FILE|-c CODE [ARG...]`,
/// `plugin add [-y] PLUGIN [NAME]`, `plugin
/// sync [-q]`, `plugin update [-q] [--offline|--reuse[=AGE]] [SOURCE...]`, `plugin fetch [-q] [--reuse[=AGE]]
/// [SOURCE...]` and `plugin check [-q]`, also available as `__luish_internal
/// plugin`. `name` is the command, for error messages.
///
/// `plugin restore NAME PATH [OPTION=VALUE...]`, which `savestate` prints,
/// loads a plugin under a name, with its options, without running its shell
/// files (`init.lsh`, `rc.lsh`), whose effects are in the saved state.
pub fn run(sh: &mut Shell, name: &[u8], argv: &[Vec<u8>]) -> ExecResult {
    let args = argv.get(1..).unwrap_or_default();
    match argv.first().map(|a| a.as_slice()) {
        Some(b"load") if args.first().is_some_and(|a| a == b"-c") => match args {
            [_, code, plugin] if !plugin.is_empty() && !plugin.contains(&b'/') => {
                if sh.no_plugins {
                    return Ok(0);
                }
                load_code(sh, name, plugin, code)
            }
            [_, _, plugin] => {
                sh.berr(name, format!("{}: bad plugin name", String::from_utf8_lossy(plugin)));
                Ok(2)
            }
            _ => {
                sh.berr(name, USAGE);
                Ok(2)
            }
        },
        Some(b"load") if !args.is_empty() => {
            // Each plugin, with the options after it.
            let mut plugins: Vec<(&[u8], OptionArgs)> = Vec::new();
            for a in args {
                match (option_arg(a), plugins.last_mut()) {
                    (Some(o), Some((_, opts))) => opts.push(o),
                    (Some(_), None) => {
                        sh.berr(name, USAGE);
                        return Ok(2);
                    }
                    (None, _) => plugins.push((a, Vec::new())),
                }
            }
            let mut status = 0;
            for (a, opts) in plugins {
                if !sh.no_plugins {
                    status = load(sh, name, a, opts, None)?.max(status);
                }
            }
            Ok(status)
        }
        Some(b"restore") if args.len() >= 2 => {
            if sh.no_plugins {
                return Ok(0);
            }
            let Some(opts) = args[2..].iter().map(|a| option_arg(a)).collect() else {
                sh.berr(name, USAGE);
                return Ok(2);
            };
            load(sh, name, &args[1], opts, Some(args[0].clone()))
        }
        Some(sub @ (b"list-loaded" | b"list-available")) => {
            let names = match (sub, args) {
                (b"list-loaded", []) => loaded_names(sh),
                (b"list-available", []) => not_loaded(sh, false),
                (b"list-available", [a]) if matches!(a.as_slice(), b"-a" | b"--all") => not_loaded(sh, true),
                _ => {
                    sh.berr(name, USAGE);
                    return Ok(2);
                }
            };
            let mut out = Vec::new();
            list_names(sh, sub == b"list-loaded", &names, &mut out);
            Ok(sh.out_status(&out))
        }
        Some(sub @ (b"sync" | b"update" | b"fetch")) => {
            let (mut quiet, mut trust, mut i) = (false, Trust::Never, 0);
            while let Some(a) = args.get(i) {
                match a.as_slice() {
                    b"-q" | b"--quiet" => quiet = true,
                    b"--offline" if sub == b"update" => trust = Trust::Always,
                    b"--reuse" if sub != b"sync" => trust = Trust::Within(DEFAULT_REUSE),
                    a if sub != b"sync" && a.starts_with(b"--reuse=") => match crate::options::parse_age(&a[8..]) {
                        Some(secs) => trust = Trust::Within(secs),
                        None => {
                            let age = String::from_utf8_lossy(&a[8..]);
                            sh.berr(name, format!("--reuse={age}: bad age (such as 30s, 15m, 2h, 7d or 1w)"));
                            return Ok(2);
                        }
                    },
                    _ => break,
                }
                i += 1;
            }
            match (sub, &args[i..]) {
                (b"sync", []) => sync(sh, name, None, trust, quiet),
                (b"update", names) => sync(sh, name, Some(names), trust, quiet),
                (b"fetch", names) => prefetch(sh, name, names, trust, quiet),
                _ => {
                    sh.berr(name, USAGE);
                    Ok(2)
                }
            }
        }
        Some(b"run") if !args.is_empty() => run_rhai(sh, name, args),
        // (What the automatic checks run in the background: not for users.)
        Some(b"auto-fetch") if args.len() == 1 => match crate::options::parse_age(&args[0]) {
            Some(freq) => auto_fetch(sh, name, freq),
            None => {
                sh.berr(name, USAGE);
                Ok(2)
            }
        },
        Some(b"check") if args.iter().all(|a| matches!(a.as_slice(), b"-q" | b"--quiet")) => {
            check(sh, name, !args.is_empty())
        }
        Some(b"add") => add(sh, name, args),
        Some(b"unload") if !args.is_empty() => {
            let mut status = 0;
            for a in args {
                if !unload(sh, a) {
                    sh.berr(name, format!("{}: not loaded", String::from_utf8_lossy(a)));
                    status = 1;
                } else {
                    confirm(sh, "Unloaded", a);
                }
            }
            Ok(status)
        }
        _ => {
            sh.berr(name, USAGE);
            Ok(2)
        }
    }
}

/// How far `plugin update` and `plugin fetch` trust what the last `plugin
/// fetch` of all the sources fetched, instead of asking the sources.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Trust {
    /// Never: the default.
    Never,
    /// If it ran at most this many seconds ago, and has every source
    /// (`--reuse`); else as `Never`.
    Within(u64),
    /// Always (`plugin update --offline`): an error without one, or if a
    /// source wasn't fetched.
    Always,
}

/// `--reuse` without an age: 15 minutes.
const DEFAULT_REUSE: u64 = 15 * 60;

/// The arguments `OPTION=VALUE` of `plugin load` (and `plugin restore`).
type OptionArgs = Vec<(String, String)>;

/// An argument `OPTION=VALUE` of `plugin load`, or `None` for a plugin.
fn option_arg(arg: &[u8]) -> Option<(String, String)> {
    let i = arg.iter().position(|&c| c == b'=')?;
    let key = std::str::from_utf8(&arg[..i]).ok().filter(|k| valid_option_name(k))?;
    Some((key.to_string(), String::from_utf8_lossy(&arg[i + 1..]).into_owned()))
}

/// The name of a plugin's option: letters, digits, `-` and `_`.
fn valid_option_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// Whether to confirm what `plugin` did: at the prompt of an interactive
/// shell (not in its startup files, a function or `$(...)`), on a terminal.
#[cfg(feature = "plugins")]
fn confirms(sh: &Shell) -> bool {
    sh.opt(Opt::Interactive) && sh.frames.is_empty() && crate::sys::isatty(1)
}

/// Says what `plugin` did to the plugin `name`, if it confirms.
#[cfg(feature = "plugins")]
fn confirm(sh: &Shell, verb: &str, name: &[u8]) {
    if confirms(sh) {
        use ui::Kind;
        let name = String::from_utf8_lossy(name);
        let line = ui::Ui::new(sh).line(&[(Kind::Ok, verb), (Kind::Name, &name)]);
        sh.out(line.as_bytes());
    }
}

#[cfg(not(feature = "plugins"))]
fn confirm(_: &Shell, _: &str, _: &[u8]) {}

/// The output of `plugin list-loaded` and `plugin list-available`: the
/// names, one per line. On a terminal they are coloured, and an empty list
/// is said so (`loaded` for which list).
#[cfg(feature = "plugins")]
fn list_names(sh: &Shell, loaded: bool, names: &[Vec<u8>], out: &mut Vec<u8>) {
    use ui::Kind;
    let ui = ui::Ui::new(sh);
    if names.is_empty() && crate::sys::isatty(1) {
        let msg = if loaded {
            "No plugins loaded"
        } else {
            "No plugins to load"
        };
        out.extend_from_slice(ui.line(&[(Kind::Dim, msg)]).as_bytes());
    }
    for name in names {
        out.extend_from_slice(ui.paint(Kind::Name, &String::from_utf8_lossy(name)).as_bytes());
        out.push(b'\n');
    }
}

#[cfg(not(feature = "plugins"))]
fn list_names(_: &Shell, _: bool, names: &[Vec<u8>], out: &mut Vec<u8>) {
    for name in names {
        out.extend_from_slice(name);
        out.push(b'\n');
    }
}

/// The names of the loaded plugins.
pub fn loaded_names(sh: &Shell) -> Vec<Vec<u8>> {
    sh.plugins.as_ref().map_or_else(Vec::new, |host| host.names())
}

/// The directory where `plugin load` finds plugins by name.
pub fn plugin_dir(sh: &Shell) -> Option<Vec<u8>> {
    let mut p = crate::startcache::xdg_dir(sh, b"XDG_CONFIG_HOME", b"/.config")?;
    p.extend_from_slice(b"/luish/plugins");
    Some(p)
}

/// The names of the plugins in `dir` (the plugin directory), sorted: its
/// `.rhai` and `.lsh` files without the suffix, and its directories that
/// are plugins (that have an entry point).
pub fn available_names(dir: &[u8]) -> Vec<Vec<u8>> {
    let mut names: Vec<_> = crate::sys::read_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|n| match n.strip_suffix(b".rhai").or_else(|| n.strip_suffix(b".lsh")) {
            Some(base) => Some(base.to_vec()),
            None => {
                let p = [dir, b"/", &n].concat();
                (is_dir(&p) && is_plugin_dir(&p)).then_some(n)
            }
        })
        .filter(|n| !n.is_empty() && !n.starts_with(b"."))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// [`available_names`] less the libraries, which `plugin list-available`
/// (without `-a`) and Tab leave out.
pub fn visible_names(dir: &[u8]) -> Vec<Vec<u8>> {
    (available_names(dir).into_iter())
        .filter(|n| !is_library_in(dir, n))
        .collect()
}

/// Whether the plugin `name` of the collection `dir` is a library: a
/// directory (as `NAME.rhai` and `NAME.lsh` come first) that is one.
fn is_library_in(dir: &[u8], name: &[u8]) -> bool {
    let p = [dir, b"/", name].concat();
    is_library(&p)
        && [&b".rhai"[..], b".lsh"]
            .iter()
            .all(|s| crate::sys::stat(&[&p[..], *s].concat()).is_none())
}

/// Whether `path` is a library: a directory whose `plugin.toml` says
/// `library = true`. Libraries are plugins for other plugins to use, which
/// are loaded as any other but not offered to the user.
pub fn is_library(path: &[u8]) -> bool {
    use toml_span::value::ValueInner;
    let file = [path, b"/plugin.toml"].concat();
    let Ok(bytes) = std::fs::read(crate::interactive::to_path(&file)) else {
        return false;
    };
    // Most manifests don't have the key: don't parse those.
    if !bytes.windows(7).any(|w| w == b"library") {
        return false;
    }
    let Some(mut root) = std::str::from_utf8(&bytes)
        .ok()
        .filter(|t| crate::config::toml_within_depth_limit(t, crate::config::TOML_MAX_DEPTH))
        .and_then(|t| toml_span::parse(t).ok())
    else {
        return false;
    };
    match root.take() {
        ValueInner::Table(mut t) => t
            .remove("library")
            .is_some_and(|mut v| matches!(v.take(), ValueInner::Boolean(true))),
        _ => false,
    }
}

#[cfg(feature = "plugins")]
/// The plugins of the collection `dir` (a source's) that count when looking
/// for its only one: those that aren't libraries, or, if all are, the
/// libraries.
fn main_names(dir: &[u8]) -> Vec<Vec<u8>> {
    let all = collection_names(dir);
    let visible: Vec<_> = (all.iter()).filter(|n| !is_library_in(dir, n)).cloned().collect();
    match visible.is_empty() {
        true => all,
        false => visible,
    }
}

/// How deep [`collection_names`] looks for sub-collections.
#[cfg(feature = "plugins")]
const MAX_DEPTH: usize = 8;

#[cfg(feature = "plugins")]
/// The plugins of the collection `dir` (a source's), as paths from it,
/// sorted: its own ([`available_names`]), and those of its sub-collections
/// (its directories that aren't plugins) as `SUB/NAME`.
fn collection_names(dir: &[u8]) -> Vec<Vec<u8>> {
    fn collect(dir: &[u8], prefix: &[u8], depth: usize, seen: &mut Vec<(u64, u64)>, out: &mut Vec<Vec<u8>>) {
        if let Some(st) = crate::sys::stat(dir) {
            let id = (st.st_dev, st.st_ino);
            if seen.contains(&id) {
                return;
            }
            seen.push(id);
        }
        let own = available_names(dir);
        if depth < MAX_DEPTH {
            for n in crate::sys::read_dir(dir).unwrap_or_default() {
                if !n.starts_with(b".") && is_collection(dir, &n) {
                    collect(
                        &[dir, b"/", &n].concat(),
                        &[prefix, &n, b"/"].concat(),
                        depth + 1,
                        seen,
                        out,
                    );
                }
            }
        }
        out.extend(own.into_iter().map(|n| [prefix, &n].concat()));
    }
    let mut out = Vec::new();
    collect(dir, b"", 0, &mut Vec::new(), &mut out);
    out.sort_unstable();
    out
}

#[cfg(feature = "plugins")]
/// Whether `name` in the collection `dir` is a sub-collection: a directory
/// that isn't a plugin, without a `NAME.rhai` or `NAME.lsh` that would be
/// the plugin `name`.
fn is_collection(dir: &[u8], name: &[u8]) -> bool {
    let p = [dir, b"/", name].concat();
    is_dir(&p)
        && !is_plugin_dir(&p)
        && [&b".rhai"[..], b".lsh"]
            .iter()
            .all(|s| crate::sys::stat(&[&p[..], *s].concat()).is_none())
}

#[cfg(feature = "plugins")]
/// The kinds of plugin.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A directory of entry points (`init.lsh`, `extension.rhai`, ...).
    Dir,
    /// `NAME.rhai`: a directory with only `extension.rhai`.
    Rhai,
    /// `NAME.lsh`: a directory with only `init.lsh`.
    Lsh,
}

#[cfg(feature = "plugins")]
/// A plugin found on disk.
#[derive(Clone, Debug)]
struct Found {
    path: Vec<u8>,
    kind: Kind,
}

fn is_dir(path: &[u8]) -> bool {
    crate::sys::stat(path).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFDIR)
}

/// The files that make a directory a plugin.
const ENTRY_POINTS: [&[u8]; 7] = [
    b"plugin.toml",
    b"init.lsh",
    b"extension.rhai",
    b"rc.lsh",
    b"post-rc.lsh",
    b"prompt-vars.lsh",
    b"login.lsh",
];

/// Whether the directory `dir` is a plugin (has one of the entry points),
/// rather than a collection of plugins.
fn is_plugin_dir(dir: &[u8]) -> bool {
    ENTRY_POINTS
        .iter()
        .any(|f| crate::sys::stat(&[dir, b"/", f].concat()).is_some())
}

#[cfg(feature = "plugins")]
/// The plugin `name` in the collection `dir` (such as the plugin
/// directory): the first of `NAME.rhai`, `NAME.lsh` and `NAME/`.
fn find_in(dir: &[u8], name: &[u8]) -> Option<Found> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return None;
    }
    let p = [dir, b"/", name].concat();
    let rhai = [p.as_slice(), b".rhai"].concat();
    let lsh = [p.as_slice(), b".lsh"].concat();
    if crate::sys::stat(&rhai).is_some() {
        Some(Found {
            path: rhai,
            kind: Kind::Rhai,
        })
    } else if crate::sys::stat(&lsh).is_some() {
        Some(Found {
            path: lsh,
            kind: Kind::Lsh,
        })
    } else if is_dir(&p) {
        Some(Found {
            path: p,
            kind: Kind::Dir,
        })
    } else {
        None
    }
}

#[cfg(feature = "plugins")]
/// The plugin at `path` in the collection `dir`: `NAME` ([`find_in`]), or
/// `SUB/.../NAME` in its sub-collections.
fn find_path(dir: &[u8], path: &[u8]) -> Option<Found> {
    let mut dir = dir.to_vec();
    let mut parts: Vec<&[u8]> = path.split(|&c| c == b'/').collect();
    let name = parts.pop()?;
    for sub in parts {
        if !is_collection(&dir, sub) {
            return None;
        }
        dir.push(b'/');
        dir.extend_from_slice(sub);
    }
    find_in(&dir, name)
}

#[cfg(feature = "plugins")]
/// The plugin at `path`, a file or a directory: a file whose name ends in
/// `.lsh` is shell, any other file Rhai.
fn at_path(path: &[u8]) -> Found {
    let kind = match is_dir(path) {
        true => Kind::Dir,
        false if path.ends_with(b".lsh") => Kind::Lsh,
        false => Kind::Rhai,
    };
    Found {
        path: path.to_vec(),
        kind,
    }
}

#[cfg(feature = "plugins")]
/// The plugin for `plugin load ARG`: ARG itself if it contains a `/`,
/// otherwise the first of `ARG.rhai`, `ARG.lsh` and `ARG/` in the plugin
/// directory (or `ARG.rhai`, which doesn't exist, for the error).
fn find(sh: &Shell, arg: &[u8]) -> Option<Found> {
    if arg.contains(&b'/') {
        return Some(at_path(arg));
    }
    let dir = plugin_dir(sh)?;
    Some(find_in(&dir, arg).unwrap_or_else(|| Found {
        path: [dir.as_slice(), b"/", arg, b".rhai"].concat(),
        kind: Kind::Rhai,
    }))
}

#[cfg(feature = "plugins")]
/// A plugin's name: its file name without `.rhai` or `.lsh`, or its
/// directory's name.
fn plugin_name(path: &[u8], kind: Kind) -> Vec<u8> {
    let path = path.strip_suffix(b"/").unwrap_or(path);
    let base = path.rsplit(|&c| c == b'/').next().unwrap_or(path);
    let suffix: &[u8] = match kind {
        Kind::Dir => b"",
        Kind::Rhai => b".rhai",
        Kind::Lsh => b".lsh",
    };
    base.strip_suffix(suffix).unwrap_or(base).to_vec()
}

/// A plugin being loaded, for `Host::load`.
#[cfg(feature = "plugins")]
pub struct Loading {
    pub name: Vec<u8>,
    /// The plugin's absolute path (its file or directory), for `savestate`.
    pub abs: Vec<u8>,
    /// The plugin's directory (absolute): the directory of a file plugin.
    pub dir: Vec<u8>,
    /// The extension to run (its Rhai file), as given (for messages) and
    /// absolute.
    pub rhai: Option<(Vec<u8>, Vec<u8>)>,
    /// The plugin's `prompt-vars.lsh` (absolute), if it has one.
    pub prompt_vars: Option<Vec<u8>>,
    pub options: PluginOptions,
}

/// The value of a plugin's option (`[plugin-options]` in its
/// `plugin.toml`).
#[cfg(feature = "plugins")]
#[derive(Clone, PartialEq, Debug)]
pub enum OptValue {
    Str(String),
    Int(i64),
    Bool(bool),
}

#[cfg(feature = "plugins")]
impl OptValue {
    /// As the shell sees it: `true` or `false` for a boolean.
    fn text(&self) -> String {
        match self {
            OptValue::Str(s) => s.clone(),
            OptValue::Int(n) => n.to_string(),
            OptValue::Bool(b) => b.to_string(),
        }
    }
}

/// A plugin's options, in the order its `plugin.toml` declares them: those
/// given, and the defaults of the others.
#[cfg(feature = "plugins")]
pub type PluginOptions = Vec<(String, OptValue)>;

#[cfg(feature = "plugins")]
/// The variables set while a plugin's entry points run.
const PLUGIN_VARS: [&[u8]; 3] = [b"LUISH_PLUGIN_DIR", b"LUISH_PLUGIN_NAME", b"LUISH_PLUGIN_OPTIONS"];

#[cfg(feature = "plugins")]
/// Runs `f` with `LUISH_PLUGIN_DIR` and `LUISH_PLUGIN_NAME` set to `dir`
/// and `name`, and the associative array `LUISH_PLUGIN_OPTIONS` to
/// `options`, and puts them back afterwards (including on panic).
pub(super) fn with_plugin_vars<R>(
    sh: &mut Shell,
    dir: &[u8],
    name: &[u8],
    options: &PluginOptions,
    f: impl FnOnce(&mut Shell) -> R,
) -> R {
    use crate::vars::{Value, Var};

    struct Guard<'a> {
        sh: &'a mut Shell,
        saved: [Option<Var>; 3],
    }

    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            for (v, var) in PLUGIN_VARS.iter().zip(self.saved.iter_mut()) {
                self.sh.vars.restore(v.to_vec(), var.take());
            }
        }
    }

    let saved = PLUGIN_VARS.map(|v| sh.vars.take(v));
    let mut h = crate::vars::Assoc::default();
    for (k, v) in options {
        h.insert(k.as_bytes(), v.text().into_bytes());
    }
    let values = [
        Value::Str(dir.to_vec()),
        Value::Str(name.to_vec()),
        Value::Assoc(Box::new(h)),
    ];
    for (v, value) in PLUGIN_VARS.iter().zip(values) {
        let var = Var {
            value: Some(value),
            ..Default::default()
        };
        sh.vars.restore(v.to_vec(), Some(var));
    }
    let guard = Guard { sh, saved };
    f(guard.sh)
}

#[cfg(feature = "plugins")]
/// `plugin load ARG OPTION=VALUE...`, or `plugin restore NAME ARG
/// OPTION=VALUE...` (with `restore`, the name).
fn load(sh: &mut Shell, cmd: &[u8], arg: &[u8], opts: OptionArgs, restore: Option<Vec<u8>>) -> ExecResult {
    if restore.is_none() {
        return package::load(sh, cmd, arg, opts);
    }
    let Some(found) = find(sh, arg) else {
        sh.berr(cmd, "no plugin directory (HOME is not set)");
        return Ok(1);
    };
    let name = restore.unwrap_or_default();
    let options = match package::given_options(sh, &found, &String::from_utf8_lossy(&name), opts) {
        Ok(o) => o,
        Err(msg) => {
            sh.berr(cmd, msg);
            return Ok(1);
        }
    };
    load_found(sh, cmd, &found, Some(name), options, false)
}

#[cfg(feature = "plugins")]
/// The absolute form of a path, from the current directory.
fn absolute(sh: &Shell, path: &[u8]) -> Vec<u8> {
    let path = path.strip_suffix(b"/").unwrap_or(path);
    match (path.first(), &sh.curdir) {
        (Some(b'/'), _) | (_, None) => path.to_vec(),
        (_, Some(dir)) => crate::builtins::cd::canonicalize(&[dir.as_slice(), b"/", path].concat()),
    }
}

#[cfg(feature = "plugins")]
/// Loads the plugin `found`, under the name `name` (by default, from its
/// path), with its options. `fresh` is false when restoring a saved state,
/// which already has what the plugin's shell files did.
fn load_found(
    sh: &mut Shell,
    cmd: &[u8],
    found: &Found,
    name: Option<Vec<u8>>,
    options: PluginOptions,
    fresh: bool,
) -> ExecResult {
    let path = found.path.strip_suffix(b"/").unwrap_or(&found.path).to_vec();
    let abs = absolute(sh, &path);
    let name = name.unwrap_or_else(|| plugin_name(&path, found.kind));
    let (loading, init, rc) = if found.kind == Kind::Dir {
        let entry = |f: &[u8]| {
            let p = [path.as_slice(), b"/", f].concat();
            crate::sys::stat(&p)
                .is_some()
                .then(|| (p, [abs.as_slice(), b"/", f].concat()))
        };
        let (init, rhai, rc) = (entry(b"init.lsh"), entry(b"extension.rhai"), entry(b"rc.lsh"));
        let prompt_vars = entry(b"prompt-vars.lsh").map(|(_, abs)| abs);
        if !is_plugin_dir(&path) {
            sh.berr(
                cmd,
                format!(
                    "{}: not a plugin (no plugin.toml, init.lsh, extension.rhai, rc.lsh, post-rc.lsh, prompt-vars.lsh or login.lsh)",
                    String::from_utf8_lossy(&path)
                ),
            );
            return Ok(1);
        }
        let dir = abs.clone();
        let loading = Loading {
            name,
            abs,
            dir,
            rhai,
            prompt_vars,
            options,
        };
        (loading, init.map(|(_, abs)| abs), rc.map(|(_, abs)| abs))
    } else {
        if found.kind == Kind::Lsh && crate::sys::stat(&path).is_none() {
            sh.berr(
                cmd,
                format!("cannot open {}: No such file", String::from_utf8_lossy(&path)),
            );
            return Ok(1);
        }
        let dir = abs[..abs.iter().rposition(|&c| c == b'/').unwrap_or(0).max(1).min(abs.len())].to_vec();
        let (rhai, init) = match found.kind {
            Kind::Lsh => (None, Some(abs.clone())),
            _ => (Some((path, abs.clone())), None),
        };
        let loading = Loading {
            name,
            abs,
            dir,
            rhai,
            prompt_vars: None,
            options,
        };
        (loading, init, None)
    };
    // A changed plugin must invalidate the startup cache (`startcache.rs`).
    // (`.` records the shell files it runs.)
    if let (Some(rec), Some((_, abs))) = (&mut sh.sourced_files, &loading.rhai) {
        rec.push(abs.clone());
    }
    let host = sh.plugins.get_or_insert_with(|| std::rc::Rc::new(Host::new())).clone();
    let (dir, name, options) = (loading.dir.clone(), loading.name.clone(), loading.options.clone());
    if host.loaded_inline(&name) == Some(true) {
        let name = String::from_utf8_lossy(&name);
        sh.berr(cmd, format!("warning: {name}: replacing the plugin loaded with -c"));
    }
    // The shell files' effects are in the saved state when restoring, and
    // `rc.lsh` is only for interactive shells (and their subshells).
    let interactive = fresh && sh.opt(Opt::Interactive);
    let rc = rc.filter(|_| interactive);
    // During `rc.d`, `post-rc.lsh` and the `post-rc` hooks wait for its end
    // (`post_rc_files`, `post_rc_hooks`).
    let post_rc = interactive && !sh.in_rc;
    let is_dir = found.kind == Kind::Dir;
    // `plugin.toml`'s options, aliases and key bindings are for interactive
    // shells, as `rc.lsh`, and come just before it.
    let manifest = is_dir.then(|| [dir.as_slice(), b"/plugin.toml"].concat());
    if let (Some(rec), Some(file), true) = (&mut sh.sourced_files, &manifest, fresh)
        && !rec.contains(file)
    {
        rec.push(file.clone());
    }
    let manifest = manifest.filter(|_| interactive);
    with_plugin_vars(sh, &dir, &name, &options, |sh| {
        if let Some(init) = init.filter(|_| fresh) {
            dot(sh, init)?;
        }
        let r = match host.load(sh, cmd, loading) {
            Ok(0) => {
                if let Some(manifest) = manifest {
                    crate::config::load_plugin_manifest(sh, &manifest);
                }
                rc.map_or(Ok(0), |rc| dot(sh, rc))
            }
            r => r,
        };
        match r {
            Ok(0) if post_rc => {
                let file = [dir.as_slice(), b"/post-rc.lsh"].concat();
                if is_dir && crate::sys::stat(&file).is_some() {
                    dot(sh, file)?;
                }
                host.run_plugin_hooks(sh, HookKind::PostRc, &name).map(|_| 0)
            }
            r => r,
        }
    })
}

/// `plugin load -c CODE NAME`, whose directory is the current one.
#[cfg(feature = "plugins")]
fn load_code(sh: &mut Shell, cmd: &[u8], name: &[u8], code: &[u8]) -> ExecResult {
    let host = sh.plugins.get_or_insert_with(|| std::rc::Rc::new(Host::new())).clone();
    let dir = sh.curdir.clone().or_else(crate::sys::getcwd).unwrap_or_default();
    let vars_dir = dir.clone();
    let r = with_plugin_vars(sh, &vars_dir, name, &Vec::new(), |sh| {
        host.load_code(sh, cmd, name, code, dir)
    });
    if matches!(r, Ok(0)) {
        confirm(sh, "Loaded", name);
    }
    r
}

#[cfg(not(feature = "plugins"))]
fn load_code(sh: &mut Shell, cmd: &[u8], _: &[u8], _: &[u8]) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

#[cfg(feature = "plugins")]
fn dot(sh: &mut Shell, file: Vec<u8>) -> ExecResult {
    crate::builtins::misc::dot(sh, &[b".".to_vec(), file]).map(|_| 0)
}

/// Runs the `post-rc.lsh` of each directory plugin loaded, in the order
/// they were loaded, after the files of `rc.d` (in its cache).
#[cfg(feature = "plugins")]
pub fn post_rc_files(sh: &mut Shell) {
    let Some(host) = sh.plugins.clone() else {
        return;
    };
    for (name, abs) in host.loaded() {
        let file = [abs.as_slice(), b"/post-rc.lsh"].concat();
        if !is_dir(&abs) || crate::sys::stat(&file).is_none() {
            continue;
        }
        let options = host.options(&name).unwrap_or_default();
        let r = with_plugin_vars(sh, &abs, &name, &options, |sh| dot(sh, file));
        if let Err(Flow::Exit(n)) = r {
            sh.exit(n);
        }
    }
}

#[cfg(not(feature = "plugins"))]
pub fn post_rc_files(_: &mut Shell) {}

/// Runs the `post-rc` hooks, after `rc.d` (cached or not).
pub fn post_rc_hooks(sh: &mut Shell) {
    if let Some(host) = sh.plugins.clone()
        && let Err(Flow::Exit(n)) = host.run_hooks(sh, HookKind::PostRc, &[])
    {
        sh.exit(n);
    }
}

#[cfg(feature = "plugins")]
/// Runs `script` in a subshell, as `$(...)` does, and returns its status
/// and its output. Its standard error is the shell's.
fn capture(sh: &mut Shell, script: &[u8]) -> Result<(i32, Vec<u8>), &'static str> {
    use crate::sys;
    let deadline = rhai::deadline();
    let own_pgrp = deadline.is_some();
    let Ok((r, w)) = sys::pipe() else {
        return Err("cannot create a pipe");
    };
    let pid = match sh.fork_or_error() {
        Ok(pid) => pid,
        Err(_) => {
            sys::close(r);
            sys::close(w);
            return Err("cannot fork");
        }
    };
    if pid == 0 {
        rhai::reset_child();
        if own_pgrp {
            let _ = sys::setpgid(0, 0);
        }
        sys::close(r);
        let _ = sys::dup_to_stdio(w, 1);
        let res = sh.run_string(script);
        sh.child_exit(res);
    }
    if own_pgrp {
        let _ = sys::setpgid(pid, pid);
    }
    sys::close(w);
    let (mut read, stop) = read_pipes_until(&[r], deadline);
    if let Some(reason) = stop {
        terminate_child(sh, pid, own_pgrp);
        return Err(reason);
    }
    let out = read.swap_remove(0);
    match wait_child_until(sh, pid, deadline) {
        Ok(status) => Ok((status, out)),
        Err(reason) => {
            terminate_child(sh, pid, own_pgrp);
            Err(reason)
        }
    }
}

/// Where the standard error of a program run by [`capture_argv`] goes.
#[cfg(feature = "plugins")]
#[derive(Clone, Copy, PartialEq)]
enum Stderr {
    /// To /dev/null.
    Discard,
    /// To the shell's standard error.
    Inherit,
    /// Into the output, as `2>&1` does.
    Merge,
    /// Read, and returned apart from the output.
    Return,
}

#[cfg(feature = "plugins")]
/// Exit status returned when a per-call `timeout` on `sh::capture` expires
/// (matching GNU `timeout(1)`).
const TIMEOUT_STATUS: i32 = 124;

#[cfg(feature = "plugins")]
struct CaptureSpec<'a> {
    env: &'a [(&'a [u8], Option<&'a [u8]>)],
    stderr: Stderr,
    timeout: Option<std::time::Duration>,
    cwd: Option<&'a [u8]>,
    stdin: Option<&'a [u8]>,
}

#[cfg(feature = "plugins")]
/// Writes `data` to an anonymous close-on-exec file descriptor (memfd,
/// falling back to an unlinked temp file) rewound to offset 0, so a child
/// can read arbitrarily large stdin without pipe deadlocks.
fn stdin_fd(data: &[u8]) -> Result<i32, &'static str> {
    use crate::sys;
    let fd = match sys::memfd() {
        Ok(fd) => fd,
        Err(_) => {
            let Ok((fd, path)) = sys::mkstemp(b"/tmp/luish-stdin-") else {
                return Err("cannot create stdin buffer");
            };
            sys::unlink(&path);
            fd
        }
    };
    if !sys::write_all(fd, data) || sys::lseek(fd, 0, libc::SEEK_SET).is_err() {
        sys::close(fd);
        return Err("cannot prepare stdin");
    }
    Ok(fd)
}

#[cfg(feature = "plugins")]
#[cfg_attr(not(test), allow(dead_code))]
fn capture_argv(sh: &mut Shell, argv: &[Vec<u8>], stderr: Stderr) -> Result<(i32, Vec<u8>, Vec<u8>), &'static str> {
    capture_argv_opts(
        sh,
        argv,
        CaptureSpec {
            env: &[],
            stderr,
            timeout: None,
            cwd: None,
            stdin: None,
        },
    )
}

#[cfg(feature = "plugins")]
fn capture_argv_env(
    sh: &mut Shell,
    argv: &[Vec<u8>],
    extra_env: &[(&[u8], &[u8])],
    stderr: Stderr,
) -> Result<(i32, Vec<u8>, Vec<u8>), &'static str> {
    let env: Vec<(&[u8], Option<&[u8]>)> = extra_env.iter().map(|&(k, v)| (k, Some(v))).collect();
    capture_argv_opts(
        sh,
        argv,
        CaptureSpec {
            env: &env,
            stderr,
            timeout: None,
            cwd: None,
            stdin: None,
        },
    )
}

#[cfg(feature = "plugins")]
fn capture_argv_opts(
    sh: &mut Shell,
    argv: &[Vec<u8>],
    spec: CaptureSpec<'_>,
) -> Result<(i32, Vec<u8>, Vec<u8>), &'static str> {
    use crate::sys;
    let CaptureSpec {
        env: extra_env,
        stderr,
        timeout,
        cwd,
        stdin,
    } = spec;
    if let Some(dir) = cwd
        && (!sys::is_dir(dir) || !sys::access(dir, libc::X_OK))
    {
        return Err("cannot change directory");
    }
    let outer = rhai::deadline();
    let call_deadline = timeout.map(|d| std::time::Instant::now() + d);
    let call_wins = call_deadline.is_some_and(|c| outer.is_none_or(|o| c < o));
    let effective = match (outer, call_deadline) {
        (Some(o), Some(c)) => Some(o.min(c)),
        (o, c) => o.or(c),
    };
    let own_pgrp = effective.is_some();
    let in_fd = match stdin {
        Some(data) => Some(stdin_fd(data)?),
        None => None,
    };
    let Ok((r, w)) = sys::pipe() else {
        if let Some(fd) = in_fd {
            sys::close(fd);
        }
        return Err("cannot create a pipe");
    };
    let err_pipe = match stderr {
        Stderr::Return => match sys::pipe() {
            Ok(p) => Some(p),
            Err(_) => {
                if let Some(fd) = in_fd {
                    sys::close(fd);
                }
                sys::close(r);
                sys::close(w);
                return Err("cannot create a pipe");
            }
        },
        _ => None,
    };
    let pid = match sh.fork_or_error() {
        Ok(pid) => pid,
        Err(_) => {
            if let Some(fd) = in_fd {
                sys::close(fd);
            }
            for fd in [Some((r, w)), err_pipe].into_iter().flatten().flat_map(|(a, b)| [a, b]) {
                sys::close(fd);
            }
            return Err("cannot fork");
        }
    };
    if pid == 0 {
        rhai::reset_child();
        sh.plugins = None;
        if own_pgrp {
            let _ = sys::setpgid(0, 0);
        }
        if let Some(dir) = cwd
            && sys::chdir(dir).is_err()
        {
            sys::exit(126);
        }
        sys::close(r);
        match in_fd {
            Some(fd) => {
                let _ = sys::dup_to_stdio(fd, 0);
            }
            None => {
                if let Ok(fd) = sys::open(b"/dev/null", libc::O_RDONLY, 0) {
                    let _ = sys::dup_to_stdio(fd, 0);
                }
            }
        }
        let _ = sys::dup_to_stdio(w, 1);
        match (stderr, err_pipe) {
            (Stderr::Discard, _) => {
                if let Ok(fd) = sys::open(b"/dev/null", libc::O_WRONLY, 0) {
                    let _ = sys::dup_to_stdio(fd, 2);
                }
            }
            (Stderr::Merge, _) => {
                let _ = sys::dup2(1, 2);
            }
            (Stderr::Return, Some((er, ew))) => {
                sys::close(er);
                let _ = sys::dup_to_stdio(ew, 2);
            }
            _ => {}
        }
        if extra_env.is_empty() {
            sh.exec_argv(argv, None);
        } else {
            let mut env = sh.vars.environ();
            let mut alt_path: Option<&[u8]> = None;
            for &(k, v) in extra_env {
                let prefix = [k, b"="].concat();
                env.retain(|e| !e.as_bytes().starts_with(&prefix));
                match v {
                    Some(val) => {
                        if k == b"PATH" {
                            alt_path = Some(val);
                        }
                        let entry = [k, b"=", val].concat();
                        if let Ok(c) = std::ffi::CString::new(entry) {
                            env.push(c);
                        }
                    }
                    None => {
                        if k == b"PATH" {
                            alt_path = None;
                            sh.vars.restore(b"PATH".to_vec(), None);
                            sh.hash.clear();
                        }
                    }
                }
            }
            sh.exec_named(&argv[0], argv, alt_path, &env);
        }
    }
    if own_pgrp {
        let _ = sys::setpgid(pid, pid);
    }
    if let Some(fd) = in_fd {
        sys::close(fd);
    }
    sys::close(w);
    let mut fds = vec![r];
    if let Some((er, ew)) = err_pipe {
        sys::close(ew);
        fds.push(er);
    }
    let (mut read, stop) = read_pipes_until(&fds, effective);
    let err = if read.len() > 1 {
        read.pop().unwrap_or_default()
    } else {
        Vec::new()
    };
    let out = read.pop().unwrap_or_default();
    let handle_stop = |sh: &mut Shell, reason: &'static str, out: Vec<u8>, err: Vec<u8>| {
        terminate_child(sh, pid, own_pgrp);
        if reason == rhai::TIMEOUT && call_wins {
            Ok((TIMEOUT_STATUS, out, err))
        } else {
            Err(reason)
        }
    };
    if let Some(reason) = stop {
        return handle_stop(sh, reason, out, err);
    }
    match wait_child_until(sh, pid, effective) {
        Ok(status) => Ok((status, out, err)),
        Err(reason) => handle_stop(sh, reason, out, err),
    }
}

#[cfg(feature = "plugins")]
pub(super) fn wait_child_until(
    sh: &mut Shell,
    pid: i32,
    deadline: Option<std::time::Instant>,
) -> Result<i32, &'static str> {
    let Some(deadline) = deadline else {
        return Ok(sh.wait_for(pid));
    };
    let mut pause_ms = 1i32;
    loop {
        match crate::sys::waitpid(pid, libc::WNOHANG) {
            Ok(Some((_, ws))) => return Ok(ws.code()),
            Ok(None) => {}
            Err(libc::EINTR) => {}
            Err(_) => return Ok(sh.wait_for(pid)),
        }
        if crate::signals::is_pending(libc::SIGINT) {
            return Err(rhai::INTERRUPTED);
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err(rhai::TIMEOUT);
        }
        let rem_ms = deadline.duration_since(now).as_millis().min(i32::MAX as u128) as i32;
        let wait_ms = rem_ms.clamp(1, pause_ms);
        // SAFETY: empty poll used as a brief sleep bounded by the deadline.
        unsafe { libc::poll(std::ptr::null_mut(), 0, wait_ms) };
        pause_ms = (pause_ms * 2).min(10);
    }
}

#[cfg(feature = "plugins")]
/// Terminates and reaps a timed-out or interrupted helper child process.
/// When `pgrp` is true, signals the child's process group (`-pid`) as well
/// so grandchildren are also terminated.
pub(super) fn terminate_child(sh: &mut Shell, pid: i32, pgrp: bool) {
    use crate::sys;
    let signal_target = |sig| {
        if pgrp {
            let _ = sys::kill(-pid, sig);
        }
        let _ = sys::kill(pid, sig);
    };
    signal_target(libc::SIGTERM);
    for _ in 0..10 {
        match sys::waitpid(pid, libc::WNOHANG) {
            Ok(Some(_)) | Err(libc::ECHILD) => return,
            _ => {}
        }
        // SAFETY: empty poll used as a brief 5ms wait without signals.
        unsafe { libc::poll(std::ptr::null_mut(), 0, 5) };
    }
    signal_target(libc::SIGKILL);
    loop {
        match sys::waitpid(pid, 0) {
            Ok(Some(_)) | Err(libc::ECHILD) => return,
            Err(libc::EINTR) => continue,
            _ => {
                let _ = sh.wait_for(pid);
                return;
            }
        }
    }
}

#[cfg(feature = "plugins")]
/// Reads the pipes `fds` to their ends, together, so that a writer that
/// fills one while another is being read doesn't block, and closes them.
/// Returns `Some(reason)` if stopped early by `deadline` or `SIGINT`.
pub(super) fn read_pipes_until(
    fds: &[i32],
    deadline: Option<std::time::Instant>,
) -> (Vec<Vec<u8>>, Option<&'static str>) {
    use crate::sys;
    let mut data = vec![Vec::new(); fds.len()];
    let mut open: Vec<usize> = (0..fds.len()).collect();
    /// Maximum bytes buffered across stdout/stderr pipes in a single capture
    /// call, preventing runaway child output from bypassing the Rhai RSS cap.
    const MAX_CAPTURE_BYTES: usize = 128 << 20;
    let mut buf = [0u8; 4096];
    let mut total: usize = 0;
    let mut stop = None;
    while !open.is_empty() {
        let mut polled: Vec<_> = open
            .iter()
            .map(|&i| libc::pollfd {
                fd: fds[i],
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        match sys::poll_until(&mut polled, deadline) {
            Ok(true) => {}
            Ok(false) => {
                stop = Some(rhai::TIMEOUT);
                break;
            }
            Err(libc::EINTR) if crate::signals::is_pending(libc::SIGINT) => {
                stop = Some(rhai::INTERRUPTED);
                break;
            }
            Err(_) => break,
        }
        let mut still = Vec::with_capacity(open.len());
        for (p, &i) in polled.iter().zip(&open) {
            if p.revents == 0 {
                still.push(i);
                continue;
            }
            if let Ok(n @ 1..) = sys::read(fds[i], &mut buf, false) {
                total = total.saturating_add(n);
                if total > MAX_CAPTURE_BYTES {
                    stop = Some(rhai::MEMORY_EXCEEDED);
                    break;
                }
                data[i].extend_from_slice(&buf[..n]);
                still.push(i);
            }
        }
        if stop.is_some() {
            break;
        }
        open = still;
    }
    for &fd in fds {
        sys::close(fd);
    }
    (data, stop)
}

/// For `plugin list-available`: the plugins in the plugin directory and
/// those of the sources that are installed, less those loaded (by path, as
/// a plugin can be loaded under another name) and, unless `all`, the
/// libraries.
#[cfg(feature = "plugins")]
fn not_loaded(sh: &mut Shell, all: bool) -> Vec<Vec<u8>> {
    let mut found: Vec<_> = match plugin_dir(sh) {
        Some(dir) => (available_names(&dir).into_iter())
            .filter_map(|n| Some((find_in(&dir, &n)?.path, n)))
            .collect(),
        None => Vec::new(),
    };
    found.extend(package::available(sh));
    let loaded: Vec<_> = sh.plugins.as_ref().map_or_else(Vec::new, |host| host.loaded());
    (found.into_iter())
        .filter(|(path, _)| {
            let abs = absolute(sh, path);
            !loaded.iter().any(|(_, p)| *p == abs) && (all || !is_library(path))
        })
        .map(|(_, name)| name)
        .collect()
}

#[cfg(not(feature = "plugins"))]
fn not_loaded(sh: &mut Shell, all: bool) -> Vec<Vec<u8>> {
    let names = if all { available_names } else { visible_names };
    plugin_dir(sh).map_or_else(Vec::new, |dir| names(&dir))
}

/// `plugin run FILE [ARG...]` and `plugin run -c CODE [ARG...]`.
#[cfg(feature = "plugins")]
fn run_rhai(sh: &mut Shell, cmd: &[u8], args: &[Vec<u8>]) -> ExecResult {
    if args == [b"-c"] {
        sh.berr(cmd, USAGE);
        return Ok(2);
    }
    let host = sh.plugins.get_or_insert_with(|| std::rc::Rc::new(Host::new())).clone();
    match args {
        [c, code, rest @ ..] if c == b"-c" => {
            let argv = [std::slice::from_ref(c), rest].concat();
            host.run(sh, cmd, rhai::Script::Code(code), &argv)
        }
        _ => {
            let abs = absolute(sh, &args[0]);
            // A changed file must invalidate the startup cache, as for
            // `plugin load`.
            if let Some(rec) = &mut sh.sourced_files {
                rec.push(abs.clone());
            }
            host.run(
                sh,
                cmd,
                rhai::Script::File {
                    path: &args[0],
                    abs: &abs,
                },
                args,
            )
        }
    }
}

#[cfg(not(feature = "plugins"))]
fn run_rhai(sh: &mut Shell, cmd: &[u8], _: &[Vec<u8>]) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

/// `plugin sync` and `plugin update`.
#[cfg(feature = "plugins")]
fn sync(sh: &mut Shell, cmd: &[u8], update: Option<&[Vec<u8>]>, trust: Trust, quiet: bool) -> ExecResult {
    if sh.no_plugins {
        return Ok(0);
    }
    package::sync(sh, cmd, update, trust, quiet)
}

#[cfg(not(feature = "plugins"))]
fn sync(sh: &mut Shell, cmd: &[u8], _: Option<&[Vec<u8>]>, _: Trust, _: bool) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

/// `plugin fetch`.
#[cfg(feature = "plugins")]
fn prefetch(sh: &mut Shell, cmd: &[u8], names: &[Vec<u8>], trust: Trust, quiet: bool) -> ExecResult {
    if sh.no_plugins {
        return Ok(0);
    }
    package::fetch_updates(sh, cmd, names, trust, quiet)
}

#[cfg(not(feature = "plugins"))]
fn prefetch(sh: &mut Shell, cmd: &[u8], _: &[Vec<u8>], _: Trust, _: bool) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

/// `plugin auto-fetch FREQ`.
#[cfg(feature = "plugins")]
fn auto_fetch(sh: &mut Shell, cmd: &[u8], freq: u64) -> ExecResult {
    if sh.no_plugins {
        return Ok(0);
    }
    autoupdate::auto_fetch(sh, cmd, freq)
}

#[cfg(not(feature = "plugins"))]
fn auto_fetch(sh: &mut Shell, cmd: &[u8], _: u64) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

/// `plugin add`.
#[cfg(feature = "plugins")]
fn add(sh: &mut Shell, cmd: &[u8], args: &[Vec<u8>]) -> ExecResult {
    add::add(sh, cmd, args)
}

#[cfg(not(feature = "plugins"))]
fn add(sh: &mut Shell, cmd: &[u8], _: &[Vec<u8>]) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

/// A plugin to add to `config.toml`, for the first run
/// (`interactive/firstrun.rs`).
#[cfg(feature = "plugins")]
pub use add::Addition;

#[cfg(not(feature = "plugins"))]
pub enum Addition {}

#[cfg(not(feature = "plugins"))]
impl Addition {
    pub fn collection_note(&self) -> Option<String> {
        match *self {}
    }
}

/// For the first run: what adding the plugin `spec` means, as for
/// `plugin add` (a git source is fetched).
#[cfg(feature = "plugins")]
pub fn prepare_addition(sh: &mut Shell, spec: &str) -> Result<Addition, String> {
    add::prepare(sh, spec, None)
}

#[cfg(not(feature = "plugins"))]
pub fn prepare_addition(_: &mut Shell, _: &str) -> Result<Addition, String> {
    Err("luish was built without plugin support".into())
}

/// For the first run: `text`, the text of `config.toml` at `file`, with
/// `a` added.
#[cfg(feature = "plugins")]
pub fn add_to_config(sh: &Shell, file: &[u8], text: &str, a: &Addition) -> Result<String, String> {
    add::add_to(sh, file, text.as_bytes(), a)
}

#[cfg(not(feature = "plugins"))]
pub fn add_to_config(_: &Shell, _: &[u8], _: &str, a: &Addition) -> Result<String, String> {
    match *a {}
}

/// For the first run: `plugin sync`, with its status.
pub fn sync_config(sh: &mut Shell) -> i32 {
    sync(sh, b"plugin", None, Trust::Never, false).unwrap_or(1)
}

/// `plugin check`.
#[cfg(feature = "plugins")]
fn check(sh: &mut Shell, cmd: &[u8], quiet: bool) -> ExecResult {
    if sh.no_plugins {
        return Ok(0);
    }
    package::check(sh, cmd, quiet)
}

#[cfg(not(feature = "plugins"))]
fn check(sh: &mut Shell, cmd: &[u8], _: bool) -> ExecResult {
    sh.berr(cmd, "luish was built without plugin support");
    Ok(1)
}

/// Loads the plugins that `config.toml` enables, at the start of an
/// interactive shell. Returns false if some couldn't be found, so that the
/// startup cache isn't written.
#[cfg(feature = "plugins")]
pub fn load_enabled(sh: &mut Shell) -> bool {
    sh.no_plugins || package::load_enabled(sh)
}

#[cfg(not(feature = "plugins"))]
pub fn load_enabled(_: &mut Shell) -> bool {
    true
}

#[cfg(not(feature = "plugins"))]
fn load(sh: &mut Shell, name: &[u8], arg: &[u8], _: OptionArgs, _: Option<Vec<u8>>) -> ExecResult {
    sh.berr(
        name,
        format!(
            "{}: luish was built without plugin support",
            String::from_utf8_lossy(arg)
        ),
    );
    Ok(1)
}

/// `plugin unload ARG`: the plugin loaded under the name ARG, else the one
/// that `plugin load ARG` would load (such as a path).
#[cfg(feature = "plugins")]
fn unload(sh: &mut Shell, arg: &[u8]) -> bool {
    let Some(host) = sh.plugins.clone() else {
        return false;
    };
    if host.unload(arg) {
        return true;
    }
    let path = match package::location(sh, arg) {
        Some(path) => path,
        None => match find(sh, arg) {
            Some(found) => found.path,
            None => return false,
        },
    };
    host.unload_path(&absolute(sh, &path))
}

#[cfg(not(feature = "plugins"))]
fn unload(sh: &mut Shell, name: &[u8]) -> bool {
    sh.plugins.as_ref().is_some_and(|host| host.unload(name))
}

#[cfg(all(test, feature = "plugins"))]
mod tests {
    use super::{Kind, plugin_name};

    #[test]
    fn names() {
        assert_eq!(plugin_name(b"/a/b/greet.rhai", Kind::Rhai), b"greet");
        assert_eq!(plugin_name(b"./x", Kind::Rhai), b"x");
        assert_eq!(plugin_name(b"greet.rhai", Kind::Rhai), b"greet");
        assert_eq!(plugin_name(b"/a/b/greet.lsh", Kind::Lsh), b"greet");
        assert_eq!(plugin_name(b"greet.lsh", Kind::Rhai), b"greet.lsh");
        assert_eq!(plugin_name(b"/a/b/greet/", Kind::Dir), b"greet");
        assert_eq!(plugin_name(b"dir.rhai", Kind::Dir), b"dir.rhai");
    }

    #[test]
    fn ages() {
        let age = |s: &str| crate::options::parse_age(s.as_bytes());
        assert_eq!(age("90"), Some(90));
        assert_eq!(age("30s"), Some(30));
        assert_eq!(age("15m"), Some(900));
        assert_eq!(age("2h"), Some(7200));
        assert_eq!(age("7d"), Some(7 * 86400));
        assert_eq!(age("1w"), Some(7 * 86400));
        for bad in ["", "m", "15x", "1.5h", "-1", "15 m", "99999999999999999999"] {
            assert_eq!(age(bad), None, "{bad}");
        }
    }
}
