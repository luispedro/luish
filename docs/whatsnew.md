# What's new

## Version 0.9.0 (26 December 2026)

This release makes the completion menu follow what you type, checks for
plugin updates by itself if you ask it to, adds bash's `mapfile` and zsh's
`noglob`, gives plugins widgets for the line editor and many new functions,
and fixes many bugs, also in how SSH mode and plugin fetching treat data
they shouldn't trust.

**Changed.**

- `luish --ssh HOST` starts a login shell, as ssh does, so it reads HOST's
  `login.d`, or `/etc/profile` and `~/.profile`. `-o ssh.no_login` restores
  the earlier behaviour (see [](ssh.md)).
- A plugin fetched from git can't declare sources on the local machine
  (`path`, or a local `git` URL) in its `plugin.toml`, and symbolic links
  that lead out of its repository are rejected (see [](plugins.md)).
- Plugins' hooks that run while you wait for the prompt, completers and
  widgets are stopped after 2 seconds, and a plugin whose code makes luish
  grow by more than 512 MB is stopped too.

**The completion menu.**

- While the menu lists the matches, typing narrows them and Backspace brings
  them back.
- Matches of several kinds are listed in groups under headings: aliases,
  functions, built-ins and commands, or git's branches, tags and files.
- What the matches have in common is shaded, and directories and executable
  files have colours of their own (the `menu.*` styles, see
  [](usage.md#styles)).
- The menu takes at most half the screen, says how many matches there are,
  and goes away on Ctrl-C. A long name no longer pushes all the descriptions
  to the right.
- `git submodule` is completed: its commands, options and submodules.

**Plugin updates.**

- `plugin fetch` downloads updates without applying them, and
  `plugin update --offline` applies what it found, without the network.
  `--reuse` uses a recent fetch instead of asking again.
- With `plugins = "notify"` or `"ask"` in `config.toml`'s
  `[options.auto_update]`, luish checks for updates every week (or every
  `frequency`) in the background, and tells you or asks whether to apply
  them. It is off by default (see
  [](plugins.md#checking-for-updates-automatically)).

**Built-ins.**

- `mapfile` (or `readarray`) reads lines into an array, with all of bash's
  options (see `help mapfile`). `cmd | mapfile a`, which loses the array, is
  highlighted as a likely mistake.
- `noglob cmd args` runs `cmd` without globbing its arguments, as in zsh.
- `exec` takes `-c`, `-a NAME` and `-l`, as in zsh and bash.

**Interactive use.**

- `exit` with jobs still there lists them, and the next line suggests `fg`
  (for a stopped job) or `disown -r` (for running ones).
- The history keeps commands with a syntax error, and the lines entered
  before Ctrl-C at the `PS2` prompt, as in zsh: press Up to fix them.
- With `TERM=dumb`, Ctrl-C ends the line being read.
- Pasted lines over 32 KB aren't highlighted, so they no longer stall the
  editor.
- In SSH mode, a Tab waits at most 5 seconds for HOST.

**For plugin authors** (see [](extensions.md)).

- `sh::widget` registers a line-editor widget, to bind with `bindkey` or in
  `config.toml` or `plugin.toml`. It also works over `luish --ssh`.
- The `command-not-found` hook runs when a command isn't found.
- New modules: `json` and `toml` read and parse files (`json` also writes),
  and `style` gives the colours of the user's colour scheme.
- `sh::capture` takes a map of options (`timeout`, `env`, `stderr`, `cwd` and
  `stdin`); `fs` can write, rename and remove files and make directories and
  temporary files; and there are `sh::env_or`, `sh::opt`, `sh::isatty`,
  `sh::term_size`, `sh::is_builtin`, `sh::is_function`, `s.last_index_of`,
  `s.utf8_len` and `arr.join`.
- Completion candidates can have a `group`, a `kind` and a `display` text,
  and `std.completion` has helpers for writing completers, including from a
  program's `--help`, and `lib::check_spec` to find mistakes in them.
- **Changed:** values kept with `sh::cache_put` belong to the file that
  keeps them, so two plugins can use the same key.

**Fixes.**

- `break` and `continue` in `for` and `repeat` loops leave the right exit
  status.
- Redirections no longer leak file descriptors in some cases, and background
  jobs no longer hold open the pipes of process substitutions.
- `printf` with a very large width or precision fails cleanly instead of
  running out of memory, and formats wide integers and negative `*`
  precisions correctly.
- Very deep nesting is an error, also with a small `ulimit -s`, rather than
  a crash.
- Several shells starting at once no longer overwrite each other's startup
  cache, and more functions and aliases are restored from it exactly.
- Control characters in file names can't reach the terminal through file
  links and notifications.
- Several panics in completion, `bindkey` and history expansion are fixed.

## Version 0.8.0 (3 November 2026)

This release adds bash's and zsh's arithmetic `for` loop, `$(<file)` and
`=(cmd)`, bash's options of `read` and `wait`, and zsh's handling of jobs
when an interactive shell exits.

**Changed: jobs when the shell exits.** In an interactive shell:

- `exit` (or Ctrl-D) with jobs still running warns `You have running jobs.`
  and exits only if repeated right away, as for a stopped job and as zsh's
  `checkrunningjobs` does.
- When the shell exits, or the terminal hangs up, its jobs get SIGHUP (and
  SIGCONT if they are stopped), as zsh's `hup` does; on a hangup the shell
  saves its history and exits.
- `disown` keeps a job running, and `disown -h` keeps it in the job table but
  doesn't send it SIGHUP (and `exit` doesn't warn about it). `unsetopt
  jobs.check_running` and `unsetopt jobs.hup` restore the earlier behaviour
  (see `help setopt`).

**Language.**

- `for ((i = 0; i < n; i++)); do ...; done`, the arithmetic loop of bash and
  zsh (also with a `{ ... }` body).
- `$(<file)` is the file's contents, read by the shell itself, as in ksh,
  bash and zsh.
- `=(cmd)`, as in zsh, is the name of a temporary file holding the output of
  `cmd`, removed when the command is over.
- `setopt syntax.repeat` turns on zsh's `repeat 3 { ... }` loop, and `setopt
  syntax.fd_vars` bash's and zsh's `exec {fd}>file`, which opens a new
  descriptor and puts its number in `fd`. Both are off by default, as they
  change what valid POSIX code means (see
  [](usage.md#shell-language-extensions)).
- `. -- file` and `source -- file` skip the `--`, as in dash, bash and zsh.

**Built-ins.**

- `read` takes bash's `-d`, `-n`, `-N`, `-t`, `-u`, `-s`, `-e` and `-i`.
  Without a name, the line goes to `REPLY`, as in bash, and `read -A` without
  one fills `reply`, as in zsh. Ctrl-C and signals with a trap now interrupt
  `read`, as in dash (see `help read`).
- `wait -n` waits for the next job to finish, `-p VAR` sets `VAR` to its
  process id, and `-f` waits for stopped jobs too, as in bash (see `help
  wait`).
- In `jobs -i`, the menu is coloured, `s` continues a stopped job and `d`
  disowns one (as `disown -h`; again to undo it).
- `help [[` describes `[[ ... ]]`.

**Interactive use.**

- Lines typed ahead, or pasted together, all run; only the first did. In
  SSH mode, keys typed as a command ends are no longer lost.
- Colour schemes: `ui.ok`, `ui.warn`, `ui.bad`, `ui.dim` and `ui.strong`
  colour the menus and plugins' output (`jobs.*`, `plugin.*` and so on)
  unless those names are set themselves, so a scheme needs only these five
  (see [](colour-schemes.md)).
- `git log <Tab>` offers tracked files as well as revisions.

**Fixes.**

- `exit` without a status in a trap exits with the status from before the
  trap, as POSIX says and dash does, also from a function or subshell run
  by the trap.
- A trap that interrupts `wait` sees `$?` as 128+n, and a signal that came
  just as a child exited no longer goes unnoticed.
- After `exec N>&-`, `>&N` is an error rather than reaching a descriptor the
  shell keeps for itself.

## Version 0.7.1 (19 October 2026)

The 0.7.0 release packages failed to build, so 0.7.0 was never published
as a GitHub release; 0.7.1 is 0.7.0 with that fixed.

## Version 0.7.0 (19 October 2026)

This release makes scripts start fewer processes, adds command substitution
without a subshell, bash's `shopt` and zsh's options for globs that match
nothing, and a recommended configuration with more of zsh's conveniences.

**Fewer processes.** `basename`, `dirname`, `expr` (with integers), `seq`
(with integers), `id -u`, `id -g` and `uname` run inside the shell, without
starting a process, when they are the system's and given plain arguments.
The result is the same as the utility's: anything unusual, such as an option,
runs the utility itself. `$(echo ...)`, `$(printf ...)`,
`$(pwd)`, `$(command -v ...)`, `$(type ...)` and these utilities in `$(...)`
don't fork a subshell either, also when nested
(`$(basename "$(dirname "$f")")`). A build script that computes paths with
them now takes a third as long as under dash (see [](performance.md)).

**Command substitution in the shell itself.** `${ list; }` is replaced by
the output of `list`, as `$(list)` is, but `list` runs in the shell rather
than in a subshell, as in bash 5.3 and mksh; `${| list; }` is replaced by
the value of `REPLY` after the list (see
[](usage.md#shell-language-extensions)).

**bash's and zsh's options.**

- `shopt`, as in bash, sets the matching luish option (`globstar`,
  `autocd`, `histverify`, `nullglob`, `dotglob`, `failglob`), so that lines
  from a `.bashrc` work (see `help shopt`).
- `setopt glob.null`, `glob.dots`, `glob.fail` and `glob.fail_all` (zsh's
  `NULL_GLOB`, `GLOB_DOTS`, `NOMATCH` and `CSH_NULL_GLOB`) decide what a
  pattern that matches nothing becomes, and whether `*` matches hidden files
  (see [](globbing.md#patterns-that-match-nothing-and-hidden-files)).
- `test` and `[` accept `==`, the same as `=`, as zsh and bash do.

**Configuration.**

- The recommended configuration, which the first run and the install script
  offer, now has the luish-extra completions, `**/`, brace expansion,
  `cd.auto`, `pushd.auto`, highlighted paths and more history options (see
  [](getting-started.md#the-recommended-configuration)).
- A plugin source with `release = "luish"` takes the newest release made for
  your version of luish (a tag `vX.Y.N`), so that it never needs a newer
  luish than yours.
- **Changed:** startup files and `config.toml` are no longer cached as a
  whole unless `setopt startup.auto_cache` is on (in `config.toml`'s
  `[options.startup]`); `__luish_cache` blocks are still cached (see
  [](usage.md#cached-startup-files)).
- `setopt vars.trace_after_startup` traces variables from the first prompt
  on, without the cost of tracing the startup files.

**Completion.**

- Tab after `git` offers the repository's own aliases with every version of
  git, and completes git commands that are programs of their own (`git annex`,
  `git lfs`) with the completer of `git-annex`, `git-lfs` and so on.
- Tab on options and file names is faster.
- `vared`'s options and `__luish_internal`'s subcommands are completed, and
  `__luish_internal list-completions` lists the commands that plugins
  complete.

**For plugin authors.** `sh::glob(pattern, dir)` lists files with the
shell's patterns, braces and glob qualifiers; `sh::cache_put` and
`sh::cache_get` keep a computed value until it expires or a file it depends
on changes; a completer can hand the line over to another command's
completer (`#{delegate: WORDS, index: I}`); and lists and maps have no size
limits, with a warning when a call uses a lot of memory (see
[](extensions.md)).

**Fixes.**

- `a=1 b=$a cmd` gives `b` the value 1, as dash does.
- A script read from standard input no longer loses a first word that spans
  lines (`p='a<newline>b'`), or the lines of an alias after the first.

## Version 0.6.0 (10 October 2026)

This release brings remote shells whose line editor runs on your machine,
zsh's `vared`, and sources that plugins can make available.

**Remote shells that feel local.** `luish --ssh HOST` logs in to HOST with
ssh and runs your commands there, but edits command lines on your machine:
typing, moving in the line, the history, autosuggestions and the completion
menu don't wait for the network, while Tab completion, the prompt and your
startup files still come from HOST (see [](ssh.md)).

- luish needn't be installed on HOST: `luish --ssh` copies itself there the
  first time, in the same connection, and keeps one copy per version
  (`-o ssh.no_auto_copy` never copies, `--copy-luish` always does, and
  `--luish-path=PROGRAM` runs a luish already there).
- Commands run on a terminal of their own on HOST, so full-screen programs,
  job control, `^C`, `^Z` and window size changes work as over ssh; keys
  typed while a command runs start the next line.
- ssh's escapes `~.`, `~^Z`, `~?` and `~~` work as in ssh
  (`-o ssh.escape_char` changes `~`).
- `-e COMMAND` (or `--rsh=COMMAND`, `--ssh-command=COMMAND`) uses COMMAND
  instead of `ssh -T`, as in rsync; `luish --remote COMMAND...` works over
  any COMMAND that starts `luish --serve` at the other end.
- Your terminal's variables (`TERM`, `COLORTERM`, `TERM_PROGRAM`) and your
  locale (where HOST has none) reach HOST.
- `std.completion` completes `luish --ssh` (ssh's options, luish's own and
  hosts) and `luish --remote COMMAND`.

**`vared`**, as in zsh, edits the value of a variable with the line editor:
`vared PATH`, or `vared -p 'Message: ' -c msg` to ask for one (see
`help vared`).

**Plugins.** A plugin's `plugin.toml` can make sources available in its
`[available]` table, as `config.toml`'s `plugins.available` does, so that a
personal plugin can bring the sources of the plugins you load now and then
to every machine (see
[](plugins.md#making-sources-available-available)).

**Other improvements.** A bad glob qualifier names the word it is in, as it
may come from an expansion (`echo $PS1` with a prompt that ends in
`%(...)`).

## Version 0.5.0 (5 October 2026)

This release brings more of zsh's and bash's language, a way to find where
variables were set, a menu of the jobs, and options for plugins.

**Where variables were set.** With `setopt vars.trace` (or
`luish -o vars.trace`, to trace the startup files too), the new `where`
built-in shows the file and line that last set a variable, and the function
that ran. `setopt vars.trace_history` keeps the last changes of each
variable, which `where -a` lists, numbered and in colour (see
[](usage.md#tracing-variables)).

**Jobs.**

- `jobs -i` shows a menu of the jobs, to bring one to the foreground,
  continue, stop or kill it (`K`, then a key for the signal: `e` sends
  `TERM`, then `KILL` if the job is still there 5 s later).
- `disown`, as in zsh, with bash's `-a`, `-r` and `-h`, and jobs named by a
  process id (`disown $!`).
- `cmd &|` and `cmd &!` run `cmd` in the background and disown it, as in zsh.

**The language.**

- `a |& b` pipes standard error too, as in zsh and bash.
- `case` arms can end with `;&` (fall through to the next arm), or with `;|`
  or `;;&` (go on trying the next patterns), as in zsh and bash.
- Arithmetic has `**` (and `**=`), `++` and `--` (prefix and postfix), and
  the comma operator, as in zsh and bash.

**Plugins.**

- Plugin options: a plugin declares them in its `plugin.toml`'s
  `[plugin-options]`, and they are given in `plugins.enabled`, in
  dependencies, or as `plugin load NAME OPTION=VALUE`; extensions see them
  as `sh::plugin_options()` and shell code as `$LUISH_PLUGIN_OPTIONS` (see
  [](plugins.md#plugin-options-plugin-options)).
- `luish-version` in `plugin.toml` names the oldest luish a plugin needs; an
  older luish doesn't load the plugin, and says why (see
  [](plugins.md#the-oldest-luish-a-plugin-needs-luish-version)).
- `sh::capture_cached` is `sh::capture` with its output kept in memory for a
  while; the standard completers that read a program's `-h` use it, so
  pressing Tab again doesn't rerun the program.
- The `__luish_cache` blocks of plugins that `config.toml` enables (or that
  an `rc.d` file loads) are cached with keys of their own.

**Other improvements.** `help` is shown in colour on a terminal, with the
colour scheme in use, and large scripts parse faster, with less memory.

**Fixes.**

- `local -` restores the options when the function returns, as in dash.
- `test FILE -nt MISSING` (and `MISSING -ot FILE`) is true when `FILE`
  exists, as in POSIX and dash; `[[ ... ]]` too, as in bash.
- An empty table in `plugins.enabled` (`std.completion = { }`) enables the
  plugin, as `"*"` does, instead of nothing.

## Version 0.4.0 (4 October 2026)

This release is about the terminal: colour schemes and styles for the line
editor, richer highlighting, integration with the terminal emulator, and error
messages that show where they came from.

**Colours and highlighting.**

- Styles and colour schemes: highlighting, the completion menu and
  suggestions take their colours from named styles, set with the `style`
  built-in or in `[style]` and `[colorscheme.NAME]` tables in `config.toml` or
  a plugin's `plugin.toml`. A scheme can be a dark/light pair, chosen by the
  terminal's background colour (detected, or from `$LUISH_BACKGROUND` or
  `$COLORFGBG`), and can set the terminal's own colours (see
  [](usage.md#styles) and [](colour-schemes.md)).
- Highlighting tells kinds of command apart (built-in, function, alias,
  external, precommand), marks options, escapes, special parameters, tildes,
  braces and globs, shows exported, array and read-only variables, and marks
  syntax errors. `setopt highlight.paths` marks words that name files, and
  `setopt editor.no_highlight` turns highlighting off.
- Prompts can use the same styles, with `%[style:NAME]` and `%[style_off]`,
  and more colour names in `%F{...}` (`bright-red` and the like). Styles can
  be curly, double, dotted or dashed underlines, in a colour of their own.

**The terminal.** Prompt marks (OSC 133) and the current directory (OSC 7),
so that terminals can jump between prompts and open new tabs in the same
directory (`setopt terminal.no_integration` turns them off; see
[](usage.md#terminal-integration)). `clipcopy` copies to the clipboard through
the terminal, the new `std/notify` plugin sends a desktop notification when a
long command ends, file names in interactive error messages are links, and in
vi mode the cursor's shape shows the input mode.

**Error messages** name the file of the code that failed (not `$0`), and show
the failing line and the call stack (see [](usage.md#error-messages)).

**The language.**

- Here-strings, `cmd <<< word`, as in bash and zsh.
- Brace expansion, `a{b,c}` and `{1..10}`, with `setopt expand.braces`.
- zsh's modifiers in parameter expansion: `${x:h}`, `${x:t}`, `${x:r}`,
  `${x:e}`, `${x:a}`, `${x:A}`, `${x:u}`, `${x:l}`, and `:a` and `:A` in glob
  qualifiers and history expansion.
- Array slices, `${a[i..j]}`, as in Python.
- bash's `BASH_SOURCE` (so `${BASH_SOURCE:A:h}` is the script's directory),
  `FUNCNAME`, `BASH_LINENO` and `caller`.

**Configuration.** `config.toml` can set variables (`[env]`,
`[env.interactive]` and `[vars]`) and add directories to `PATH` (`[path]`; see
[](usage.md#settings-in-configtoml)). `install.sh` offers to write the
recommended configuration, with [luish-extra](plugins.md#more-completion-luish-extra)'s
completion for about 270 more commands.

**Plugins.**

- Plugins of a collection have full names, such as `std/completion`, so that
  short names don't clash, and collections can have sub-collections
  (`SOURCE/SUB/NAME`, or `SOURCE.SUB.NAME` in TOML).
- `plugin` uses colours and says more: `load`, `unload` and `add` say what
  they did, and `sync`, `update` and `check` list each source, with its
  plugins and a link to compare versions.
- `plugin run` runs Rhai code once, from a file or with `-c`, and `plugin load
  -c CODE NAME` loads a plugin without a file.
- Extensions can have `precmd`, `preexec` and `exit` hooks (see
  [](extensions.md#hooks)).
- `std/completion` completes luish's own built-ins (options, styles and colour
  schemes).

**Incompatible changes.** `$LUISH_HIGHLIGHT` is gone: use styles (`[style]` in
`config.toml`, or the `style` built-in) instead. Plugins of a collection are
loaded under their full name (`std/completion`, not `completion`), which
`plugin list-loaded` shows and `plugin unload` takes.

**Fixes.** `typeset -f` and the saved state now print back `${x/}`,
`` ${`cmd`} ``, a `$` before backquotes and a few other constructs correctly.
Some inputs that made luish slow or crash are now errors: an array index of
64 Mi or more, `!{}` and history expansions of more than 1 MiB, `%NG` with a
huge N, and deeply nested `${a[${a[...}}` or `$((` that isn't arithmetic.

## Version 0.3.0 (1 October 2026)

This release is about daily use: more of zsh's interactive features, completion
for many more commands, a faster startup cache that you can tune, and plugins
that can add commands.

**Interactive use.**

- History expansion: `!!`, `!$`, `!-2`, `!str`, `^old^new` and the rest, with
  `setopt history.expand` (off by default, since `!` isn't special in POSIX
  sh), and `history.verify` to edit the line before running it (see
  [](usage.md#history-expansion)).
- The right prompt, as in zsh: `RPROMPT` (or `RPS1`) and `RPROMPT2`, with
  `ZLE_RPROMPT_INDENT` and `setopt prompt.transient_rprompt` (see
  [](usage.md#the-right-prompt)).
- zsh's `print`, with `-P` for prompt expansion.
- On the first interactive run, a menu offers to write a `config.toml` with the
  recommended settings (see [](getting-started.md#the-first-run)).

**Completion.** `std.completion` now completes about 230 commands, up from 70:
shells, `find`, `sed`, `jq`, `rg`, compressors, `systemctl`, `journalctl`,
`tmux`, `curl`, `ip`, `gpg`, `cargo`, `rustup`, `go`, `gcc`, `cmake`, `python`,
`pip`, `uv`, `conda`, `pixi`, `npm`, `apt`, `dnf`, `pacman`, `brew`, `flatpak`
and more. Programs built with Cobra (`gh`, `docker`, `kubectl` ...) or Click
(`black`, `flask` ...), and nix, are asked for their own completions, and
`complete-cobra` and `complete-click` register more of them. git completion is
now part of `std.completion` (the separate `std.git-completion` is gone).

**The language.** Process substitution, `<(cmd)` and `>(cmd)`, as in bash and
zsh (see [](usage.md#shell-language-extensions)). `LUISH_VERSION`,
`LUISH_PATCHLEVEL`, `MACHTYPE`, `HOSTTYPE` and `OSTYPE` tell a script which
shell, build and system run it.

**Startup cache.** Each file of `rc.d` and `login.d` has an entry of its own,
so editing one file reruns only it and the files after it, and
`PATH=$HOME/bin:$PATH` in a startup file adds to the `PATH` of each shell.
`__luish_cache` blocks cache part of a file, keyed on the variables and files
they list, also in `$ENV` and `luishrc` (see
[](usage.md#caching-part-of-a-file)):

```sh
__luish_cache env=(NVM_DIR) files=("$NVM_DIR/alias/default") {
    . "$NVM_DIR/nvm.sh"
}
```

`check-cache` reports differences by file and block.

**Plugins.**

- `plugin add` adds a plugin (a GitHub repository, a git or file URL, or a
  path) to `config.toml` and fetches it.
- Extensions can add commands: `sh::builtin(name, fn)` registers a built-in
  written in Rhai, which `sh::read_line()` lets read its input, and `type`
  names the plugin that added it (see [](extensions.md)).
- New functions for extensions: `sh::which`, `sh::commands`, `sh::matches`,
  `sh::expand_prompt` and `fs::realpath`. `sh::capture` now takes the program
  and its arguments as an array (`sh::capture_sh` runs shell code, as
  `sh::capture` did).
- `import` is relative to the importing file, and `import
  "@SOURCE/PLUGIN/MODULE"` imports another plugin's module, such as std's
  completion engine.
- Library plugins (`library = true` in `plugin.toml`), hidden by `plugin
  list-available` unless given `-a`.
- Extensions can no longer use Rhai's `eval`.

**Incompatible changes.** `sh::capture` takes an array instead of shell code
(use `sh::capture_sh` for the old behaviour); `std.git-completion` is gone
(enable `std.completion`); `install.sh` no longer reads `LUISH_VERSION` (use
`--version`).

**Fixes.** git completion of ranges (`HEAD^..`) and of files after a
revision; `umount` completion of mount points with a newline or backslash in
them; `*` in an ssh `Include` no longer matches files that start with `.`.

## Version 0.2.0 (29 September 2026)

This release brings bash's and zsh's scripting extensions to luish. Arrays,
associative arrays, `[[ ... ]]`, `typeset` and the rest work in scripts and in
the interactive shell, and scripts that don't use them run as fast as before
(see [](performance.md)).

**Arrays.** Indexed and associative arrays, with the syntax and behaviour of
zsh's `sh` emulation, and bash's where that is silent (see
[](usage.md#arrays)):

```sh
files=(*.txt "my notes")               # indexed, counting from 0
files+=(extra)
echo "${files[-1]}" "${#files[@]}"
typeset -A size=([small]=1 [big]=10)   # associative
for k in "${!size[@]}"; do
    echo "$k=${size[$k]}"
done
```

- `read -A` (zsh) and `read -a` (bash) read a line into an array; `local`, `export` and `readonly` take arrays.
- bash's `${!a[@]}` (the indices or keys) and `${!x}` (indirection, also `${!prefix@}`).
- zsh's parameter flags: `${(j:,:)a[@]}` (join), `${(s:/:)PWD}` (split), `${(o)a[@]}` (sort), `${(k)h[@]}` (keys),
  `u`, `O`, `i`, `n`, `L`, `U`, `C` and more.
- `typeset` and `declare`, with `-a -A -i -l -u -U -f -g -p -r -x`. `typeset -U path` keeps `PATH` free of repeated
  directories, and `typeset -f` prints functions.
- Tab after `${a[` completes the indices or keys.
- Plugins can read and set arrays: `sh::getarray`, `sh::getmap` and
  `sh::setvar` with an array or a map.

**More of the language.**

- `[[ ... ]]` conditions, with patterns, `=~` regular expressions (setting `match`, `mbegin`, `mend` and
  `BASH_REMATCH`), `&&`, `||` and `-v`.
- `function NAME { ...; }`, `NAME+=value`, `${x:offset:length}` and `${x/pattern/replacement}`.
- `let`, and `builtin` (as in zsh and bash).
- `set -o pipefail`, from POSIX 2024.
- zsh's special variables: `RANDOM`, `SECONDS`, `EPOCHSECONDS`, `EPOCHREALTIME`, `UID`, `EUID`, `GID`, `EGID`,
  `HISTCMD`, and the arrays `pipestatus` (`PIPESTATUS` in bash), `path` (tied
  to `PATH`) and `dirstack` (tied to the directory stack). `SHLVL` is
  maintained.

**Interactive use.**

- Tab expands globs, variables and command substitutions in the word, as zsh
  does: `ls *.md` Tab becomes the list of files.
- The syntax highlighter colours unset variables differently (`unset` in
  `$LUISH_HIGHLIGHT`).
- `shopt` suggests the `setopt` that does the same.

**Startup cache.** `__luish_internal check-cache` reruns the startup files and
compares the result with what the cache restores, and rebuilds it if they
differ. It can run from `cron` (see [](usage.md#checking-the-caches)).

**Fixes.** Crashes on Tab after a stray `)` or after a word like `--opt=value`,
and on a plugin source with an empty path. luish no longer prints git's error
for a locked plugin commit that isn't fetched yet.

**Known problem.** The startup cache records what your files changed relative
to the environment of the shell that built it. If `conda` or `nvm` fail in
new terminals, remove the caches (`rm ~/.cache/luish/rc-*
~/.cache/luish/login-*`) and start luish once from a terminal that isn't
running another shell with the same setup. See [Cached startup
files](usage.md#cached-startup-files). A fix is planned.

**Upgrading.** The startup caches rebuild themselves the first time. Scripts
that follow POSIX behave as before, with few exceptions.

## Version 0.1.0 (27 September 2026)

The first release.

**Scripts.** The POSIX shell language and its built-ins, plus `local`, behave
as in dash. GNU `configure` scripts give the same results as under dash.

Scripts run as fast as under dash (see [](performance.md)).

**Startups are cached**: a new terminal is started in &lt; 20 ms even when
using frameworks like `conda` and `nvm` that set many options.

**Interactive use.**

- Line editing with zsh's emacs keys (or vi keys), syntax highlighting, and
  autosuggestions from the history (`editor.autosuggest`).
- History in zsh's file format, which luish and zsh can share, optionally
  between running shells (`history.share`), with `fc` and search as you type.
- Tab completion with an interactive menu and a standard library of completions
  for &gt; 70 common commands and support for falling back on bash-completion
  scripts.
- zsh's prompt sequences (`%~`, `%?`, `%F{...}`, conditions, ...), improved
  with better variable names.
- Job control (`jobs`, `fg`, `bg`, Ctrl-Z), and zsh's directory stack (`pushd`, `popd`, `dirs`).
- zsh's recursive globbing (`**/`) and glob qualifiers (`*(.om[0])`).
- `help` for every [builtin](builtins.md)

**Configuration.** Settings go in `~/.config/luish/config.toml` and
`~/.config/luish/rc.d`.

**Plugins.** Plugins are directories of shell files, with optional code in
[Rhai](https://rhai.rs) for hooks, prompt variables and Tab completion. They can
be automatically installed from GitHub and can be pinned to specific commits.
This is built-in to luish rather than built with a separate plugin manager.


