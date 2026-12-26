# `setopt`, `unsetopt`

```text
setopt [-p group] [option[=value]...]
unsetopt [-p group] [option...]
```

Turn options on or off by name, and set settings.

These commands are not in POSIX; they work as in zsh. They set the options
that `set` does, by their long names (see `set`), and also luish's own
options, which `set -o` doesn't show or accept, so that it behaves as in
dash. luish's own options have names in groups, such as `history.share`;
their earlier names (such as `sharehistory`) and zsh's (`share_history`)
also work. Case doesn't matter and `_` is ignored, so `PROMPT_PERCENT` and
`promptpercent` are the same option. A `no` prefix inverts a name:
`setopt no_err_exit` is `unsetopt errexit`, `unsetopt glob` is
`setopt noglob`, and `setopt history.no_share` is
`unsetopt history.share`.

`setopt option=value` sets an option on (`true`, `on`, `yes` or `1`) or
off (`false`, `off`, `no` or `0`), or sets a setting that has a value (see
below). As for `export`, an argument of this form is expanded as an
assignment: a `~` after the `=` (or after a `:`) is expanded, and the
value isn't split into fields, so `setopt history.file=~/.history` works.

Without arguments, `setopt` lists the options that are on and `unsetopt`
the options that are off, in alphabetical order.

`-p group`
: The names that follow are in `group`: `setopt -p history share
  file=~/.history` is `setopt history.share history.file=~/.history`, and
  `setopt -p history no_share` is `setopt history.no_share`. Without
  names, `setopt -p group` and `unsetopt -p group` print the group's
  settings, in alphabetical order, as the commands that set them
  (`setopt history.share`, `unsetopt history.ignore_space`,
  `setopt history.file='...'`); a setting with a value is left out if its
  variable isn't set. If `-p` is given more than once, the last one
  counts. The groups are `auto_update`, `cd`, `editor`, `expand`, `glob`,
  `highlight`, `history`, `jobs`, `prompt`, `pushd`, `startup`, `syntax`,
  `terminal` and `vars`.

luish's own options, all off by default except `jobs.check_running` and
`jobs.hup` in interactive shells:

`jobs.check_running` (`checkrunningjobs`)
: With job control, `exit` and end of input (Ctrl-D) warn about running
  jobs (`You have running jobs:`, with the list of jobs), as they do about
  a stopped one, and
  don't exit; exiting again right away works, as zsh's `checkjobs` and
  `checkrunningjobs` do. It is on in interactive shells unless
  `luish -o` (or `+o`) sets it; `unsetopt jobs.check_running` (or
  `check_running = false` under `[options.jobs]` in `config.toml`)
  leaves only the warning about stopped jobs, as in dash. Disowned jobs
  don't count, nor do those that `disown -h` marked (which exiting leaves
  alone).

`jobs.hup` (`hup`)
: With job control, send SIGHUP to the jobs when the shell exits, and
  SIGCONT after it to the stopped ones, as zsh's `hup` does, so that
  exiting ends them. When the terminal hangs up (its window is closed),
  the shell catches SIGHUP, sends it on to the jobs in the same way,
  saves the history and then dies of SIGHUP, as bash does. Jobs that
  `disown` removed or `disown -h` marked, and commands run with `nohup`,
  are left running. A trap on `HUP` replaces the shell's handling of a
  hangup. It is on in interactive shells unless `luish -o` (or `+o`)
  sets it; with `unsetopt jobs.hup`, jobs are left running, as in dash.

`prompt.percent` (`promptpercent`)
: Expand `%` sequences in `PS1`, `PS2` and `PS4`, after parameter
  expansion, as zsh does (see the user documentation on prompts).

`prompt.transient_rprompt` (`transientrprompt`)
: Remove the right prompt (`RPROMPT`) from the screen when a command line
  is accepted, as zsh's option does, so that it doesn't stay in the
  scrollback.

`glob.star` (`globstar`)
: `**/` in a pattern matches any number of directories, as in zsh.

`glob.bare_qualifiers` (`bareglobqual`)
: Parentheses at the end of a pattern hold zsh's glob qualifiers, as in
  `*(/)` (directories) or `*(.om[0])` (the newest file). See the
  documentation on extended globbing.

`glob.null` (`nullglob`)
: A pattern that matches no file is removed, rather than left as it is.

`glob.dots` (`globdots`)
: Patterns match names that start with `.` (but not `.` and `..`), and
  `**/` enters hidden directories.

`glob.fail` (`nomatch`)
: A pattern that matches no file is an error (`no matches found`), as
  zsh's `NOMATCH` and bash's `failglob`.

`glob.fail_all` (`cshnullglob`)
: Patterns that match no file are removed, but it is an error if none of
  the patterns of a command matches. `glob.null` wins over it, and it
  wins over `glob.fail`.

`expand.braces` (`braceexpand`)
: Brace expansion, as in bash and zsh: `f/{a,b}` is `f/a f/b`, and
  `{1..3}` is `1 2 3` (also `{01..10}`, `{10..1..3}`, `{a..e}` and
  `{1..$n}`). It applies to the words of commands and `for` and the
  elements of arrays, before their other expansions, not to
  assignments. See the documentation on compatibility for where bash and
  zsh differ.

`syntax.repeat`
: `repeat` is a reserved word, as in zsh: `repeat 3 { echo hi }` or
  `repeat 3; do echo hi; done` runs the body that many times. The count is
  expanded and then evaluated as an arithmetic expression (`repeat $n`,
  `repeat n+1`), and a count of zero or less runs the body not at all.
  `break` and `continue` work in it as in any loop. In the `{ ... }` form
  an unquoted `}` ends the command before it, so no `;` is needed, as in
  zsh. It is off by default because a command or function named `repeat`
  is valid POSIX; with it on, the reserved word wins over such a command.
  Since each line is parsed as it is read, the option applies to the lines
  after the `setopt`, not to the rest of the same line.

`syntax.fd_vars`
: `{name}` right before a redirection operator, as in bash and zsh:
  `exec {fd}>file` opens `file` on a new fd, 10 or above, and puts its
  number in `fd` (so `echo hi >&$fd` writes to it), and `exec {fd}>&-`
  closes it again. It works with every redirection operator, and with
  commands other than `exec`, after which the fd stays open too. It is off
  by default because `echo {fd}>file` is valid POSIX (it writes `{fd}`);
  as for `syntax.repeat`, it applies from the line after the `setopt` on.

`cd.auto` (`autocd`)
: A command that is only a directory's name, with no arguments or
  redirections, changes to that directory, as in zsh. It applies only to
  commands read from standard input (as in an interactive shell), not to
  scripts or `-c`, and only when there is no command, function or
  executable file of that name. A relative name not starting with `.` or
  `..` is looked for in the current directory, then in `CDPATH`.

`pushd.auto`, `pushd.ignore_dups`, `pushd.silent`
: zsh's `autopushd`, `pushdignoredups` and `pushdsilent`: `cd` pushes the
  previous directory onto the directory stack (and takes `+n` and `-n`);
  the new directory is removed from the stack after `cd`, `pushd` and
  `popd`, so that each is there once; `pushd` and `popd` don't print the
  stack. See `pushd`.

`editor.autosuggest` (`autosuggest`)
: In an interactive shell, show the rest of the newest command in the
  history that starts with the line typed, in grey after the cursor, as
  zsh-autosuggestions does. Right, End, Ctrl-F or Ctrl-E accept it, and
  Alt-F accepts its next word. After `exit` warns about jobs, the next
  line suggests a command even while empty: `fg` for a stopped job,
  `disown -r` for running ones.

`editor.no_highlight`
: Don't colour the command line as it is typed (see `style`). The
  completion menu and autosuggestions keep their styles.

`highlight.paths`
: Mark the arguments and redirection targets that name files that
  exist (style `path`), and the word under the cursor if it begins the
  name of one (`path.prefix`), as the command line is typed.

`terminal.no_integration`
: Don't tell the terminal where the prompts, command lines and command
  outputs are (OSC 133), nor the current directory (OSC 7), don't make
  file names in error messages links (OSC 8), and leave the cursor's shape
  alone in vi mode. See the user documentation on terminal
  integration.

`vars.trace`
: Record where each variable is set, which `where` shows (see `where`).
  The changes of `PATH`, `MANPATH`, `PS1`, `RPROMPT` and `RPS1` are all
  kept (up to 100), as with `vars.trace_history`. While it is on, the
  startup caches aren't used. Use `luish -o vars.trace` to trace the
  startup files too.

`vars.trace_history`
: As `vars.trace`, but keep the last 100 changes of every variable, with
  their values, for `where -a`.

`vars.trace_after_startup`
: As `vars.trace` (or `vars.trace_history`, if it is on too), but only
  once the startup files have run: set in them or with `-o`, tracing
  starts before the first command, as if `setopt vars.trace` were typed
  at the first prompt. Startup is as fast as without tracing, with its
  caches, and what it set shows as set during startup.

`startup.auto_cache`
: Cache whole startup files (those of `rc.d` and `login.d`), and
  `config.toml` with the plugins it enables, so that a new shell restores
  what they did instead of running them. Off, they run in every shell, and
  only their `__luish_cache` blocks are cached. It is read from
  `config.toml` (where `[options.startup] auto_cache = true` sets it) before
  `rc.d`, so setting it later has no effect until the next shell. See the
  user documentation on cached startup files.

The history options (see the user documentation on history):

`history.ignore_space` (`histignorespace`)
: Don't save a command that starts with a space or a tab. It stays in the
  history, to be recalled, until the next command replaces it.

`history.reduce_blanks` (`histreduceblanks`)
: Replace runs of blanks in a command by one space before it goes into
  the history, except in quotes and here-documents.

`history.save_no_dups` (`histsavenodups`)
: When the history file is trimmed, leave out commands that are repeated
  later in it.

`history.inc_append` (`incappendhistory`)
: Append each command to the history file when it is run, rather than
  when the shell exits.

`history.share` (`sharehistory`)
: As `history.inc_append`, and also read the commands that other shells
  have added to the history file, before each prompt.

`history.expand` (`banghist`, `histexpand`)
: In an interactive shell, expand history references such as `!!`, `!$`
  and `^old^new` in the lines typed, as zsh and bash do (see the user
  documentation on history expansion).

`history.verify` (`histverify`)
: With `history.expand`, put a line whose references were expanded back
  in the line editor, rather than running it.

Settings with a value, which are the shell variables in parentheses:
`setopt name=value` sets the variable (a number must be a non-negative
decimal number, and some take only certain values), and `unsetopt name`
unsets it, which gives the default back. They aren't listed by `setopt`
or `unsetopt` without arguments.

`auto_update.plugins` (`LUISH_AUTO_UPDATE_PLUGINS`)
: Whether interactive shells check for updates of the plugins fetched
  with git: `off` (the default), `notify` (tell when there are) or `ask`
  (ask whether to apply them). See the plugins page of the documentation.

`auto_update.frequency` (`LUISH_AUTO_UPDATE_FREQUENCY`)
: How long after a check another is made, as an age (`30s`, `15m`, `2h`,
  `7d`, `1w`): a week by default.

`history.file` (`HISTFILE`)
: The history file, by default `$XDG_STATE_HOME/luish/history`. An empty
  value means no file.

`history.size` (`HISTSIZE`)
: How many commands the history keeps, 1000 by default.

`history.save_size` (`SAVEHIST`)
: How many commands the history file keeps, by default as many as
  `history.size`.

Interactive shells also read these settings from
`~/.config/luish/config.toml`, where each table under `options` is a
group, as in `[options.history]`, and a key directly under `options` is a
setting by its own name. Its `alias`, `bindkey` and `plugins` tables
define aliases, key bindings and the plugins to load (see the user
documentation).

The exit status is 1 if an option doesn't exist or can't be changed
(`interactive` and `stdin`), if a value is wrong or missing, if
`unsetopt` is given a value, or if the variable of a setting is
read-only; the other options given are still set. It is also 1, and
nothing is set, if the group of `-p` doesn't exist, and 2 for an invalid
option or a missing group.
