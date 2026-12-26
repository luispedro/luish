# luish — Plan

What is still to be built towards the goals in `GOALS.md`. What is already built, and how, is in `DEVELOPING.md`
(with what was [decided against](DEVELOPING.md#decided-against)); the user documentation is in `docs/`, and the
changes of each release are in `ChangeLog`. Remove an item from here in the commit that finishes it.

## Next steps, in priority order

1. **Completion**: the generic bridge (needs a design note first), then the rest of [Completion](#completion).
2. **[Lazy function parsing](#lazy-function-parsing)** in the startup cache.
3. **[Conformance](#conformance-and-performance)**: larger `configure` scripts, more test suites, and the bash
   features that the Oils spec tests point at.
4. **[Plugins](#plugins)**: `plugin remove` first.

Deferred by the user for now: the startup gap with dash (the dynamic loader's share), and parsing large files (the
startup cache, `nvm.sh`) about twice as slowly as dash. See Performance in `DEVELOPING.md`.

## Completion

- **A generic bridge**, so that most programs get completion without a hand-written completer: programs that
  complete themselves (clap's `COMPLETE=`, `argcomplete`, Typer's; Cobra, Click and nix are done), bash-completion
  scripts (as in `luish-std-plugins/bash-completion/`, but faster), and `--help` parsing for options only (as fish
  does).
- **git**: `REV:PATH`, `git config` keys, and values for most `--option=` words.
- **Other commands**: paths on remote hosts for scp and rsync, the packages that dnf, yum and zypper can install
  (their lists take seconds; zsh keeps a cache), and options for `xargs` (luish's completer skips it as a
  precommand, so no plugin sees it).
- **The menu**: groups for more of what std's completers offer (only git's are grouped so far), `LS_COLORS` for
  files (directories and executables have their own styles), narrowing the menu while a match is selected (zsh's
  `menu select interactive`; it follows the word only while it lists the matches), fuzzy matching.

## Startup cache

### Lazy function parsing

The startup cache saves functions as source text, parsed again at every startup: on the author's setup this added
about 11 ms to a warm start, 9 ms of it parsing nvm functions that are rarely called. zsh's `autoload` parses a
function's body on its first call instead.

When replaying the cache, define each function as a stub holding its byte range in the cache text (kept in memory,
not re-read by path, since another shell may replace the cache), and parse the body on its first call. `type`, the
highlighter and the completer need only the names. The deferred parse must reproduce the parser's state at
definition time:

- **Aliases.** The cached text has already been through alias expansion, but an alias defined later (in `luishrc`,
  `_uncached.lsh` or interactively) would be expanded by a lazy parse. Parse deferred bodies with an empty alias map,
  as zsh's `autoload -U` does.
- **`glob.bare_qualifiers`**, the only option the lexer reads. Replay wraps functions with qualifiers in
  `set -o`/`+o`, which works only at parse time. Record the option's value in the stub.
- **Line numbers.** `$LINENO` values are assigned while parsing, so the stub keeps the body's first line.

A deferred parse can fail only if the unparser doesn't round-trip, which is unit-tested and fuzzed; such a bug would
move a syntax error from startup to the first call.

### Smaller items

- `check-cache` warns about a cached block that prints (output happens only when the body runs).
- While checking (so at no cost otherwise), record the inherited variables a block expands without listing them,
  and warn: `rc.d/20-nvm.lsh:2: the block reads SSH_CONNECTION, which is not in its key`.
- `check-cache` checks only entries built in the environment the cache last recorded; recording each build's
  environment (stored once per build, not per entry) would check the others too.
- **Many shells at once**: writes are locked and merged, but shells started together on a cold cache still each
  build it. A shell that must build would wait for a lock, then check the cache again.
- **Parse cache**: parsed ASTs of sourced files, keyed by fingerprint and the alias table, for the uncached parts of
  startup files, `$ENV` and `luishrc`.
- **If asked for**: `commands=(...)` in `__luish_cache`, the resolved path of each command and its fingerprint, for
  `eval "$(starship init sh)"` and the like without spelling out the path; and a time to live.

## Conformance and performance

- Larger `configure` scripts (coreutils) and distribution scripts, and the smoosh and modernish suites.
- bash features worth having, from the Oils spec tests: `(( ))` as a command, `typeset NAME+=value`,
  `[[ -v a[i] ]]` and `test -v`.
- `hyperfine` in CI (non-blocking) for startup and loop regressions, including `-c true` with and without the
  `plugins` feature. Optimisations only where profiling shows a need.

## Plugins

1. `plugin remove NAME...`, editing `config.toml` as text as `plugin add` does, and `plugin gc` for the repositories
   and checkouts the lock doesn't use (`sync` and `update` never remove them, since a running shell may still read
   their files).
2. `plugin list-loaded -l`: each plugin's source and commit, its options, and the enabled plugins that aren't
   installed; `plugin list-available -l`, showing the `description` in `plugin.toml` (ignored so far).
3. `login.lsh`: run after `login.d`, in its cache, or uncached after `~/.profile` without `login.d`. (A directory
   with one already counts as a plugin, but the file isn't run.)
4. A lock around the whole of `plugin sync` and `update`. Each repository is locked while it is fetched, but two at
   once can still overwrite each other's `plugins.lock`.
5. `auto_update.plugins = "auto"`: apply the updates that the automatic checks find without asking, listing them
   with their compare links (`notify` and `ask` are done).
6. Version requirements other than `"*"`, once plugins have versions (a `version` in `plugin.toml`, or tags).
7. In the `sh` module: `argv0()` and `positional()` (`$0`, and `$1...` as an array), and `chdir(path)`, which
   changes the directory as `cd` would, updating `PWD` and running `chpwd` hooks.
8. An example plugin with a `json` query built-in (`docs/extensions.md` already has a git-aware prompt and command
   timing).

**Later**: a plugin's `bin/` on `PATH` and `completions/`; Tab after `plugin load NAME` offering its options;
archives for systems without git.

## SSH mode

- Redraw the line when a late lookup arrives (the highlighter's pending answers), and Ctrl-C while the client waits
  for Tab. Both are harder than they look (the end of SSH mode in `DEVELOPING.md`); the first needs a fix in
  rustyline.
- **Open questions**: protocol versioning (now both ends must speak the same version, which `--ssh` ensures by
  copying the client's binary, but `--remote` and `--luish-path` don't); dropped connections (which mosh survives
  and plain SSH doesn't).

## Ideas

Not planned in detail, and in no order.

- **Arrays**, not yet asked for: more parameter flags (`q`/`Q`, `l:n:`/`r:n:`, `#`, `e`; `P` would duplicate
  `${!x}`), flags before `#` (`${(flags)#x}`), nested substitutions (`${${x#a}%b}`), and the locale's collation for
  `(o)`.
- **Terminal features**: kitty's `click_events=1` (it moves the cursor with arrow keys, so Up and Down must not
  search the history then), and the kitty keyboard protocol (needs rustyline support). Capabilities can be asked
  (XTVERSION, `CSI ? u`) with the DA1 query that `tty.rs` already sends.
- **Scripting**: a predictable strict mode, and a debugger or step-trace mode.
- **The directory of the current file**, `~.` (decided 2026-10-02 to wait; `${BASH_SOURCE:A:h}` works now): a tilde
  prefix for `${BASH_SOURCE:A:h}`, so `. ~./lib.sh` and `cfg=~./defaults.conf` need no quoting (tilde expansion isn't
  split), in the spirit of `~+` and `~-`. dash leaves `~.` as it is (no user `.`), so this changes behaviour, though
  only for a name that can't be a user. It should take the path made absolute when the file started (joined with
  the current directory then, without a syscall), so that it still works after `cd`, unlike a relative
  `BASH_SOURCE`. Open: in `-c` and on standard input, an error or `~.` left as it is.
- **Variable tracing**, beyond `setopt vars.trace` and `where`: the full call stack of an assignment in a function
  (not only the function running), "eval at FILE:LINE" for `eval`, and for list-like variables (`PATH`, `MANPATH`)
  which components each change added or removed. Inherited variables can only be traced heuristically, by walking
  up the process tree (`/proc/PID/environ` is the environment at exec time, exited ancestors break the chain, other
  users' processes can't be read); a luish started by another luish could receive exact origins through an opt-in
  environment variable.
- **History with metadata** (working directory, exit status, duration). `history.rs` owns the storage, so it can
  move to a structured store without changing the editor.
