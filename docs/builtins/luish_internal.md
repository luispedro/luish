# `__luish_internal`

```text
__luish_internal bindkey [arg...]
__luish_internal check-cache [-q] [rc|login|startup]...
__luish_internal clipcopy [file]
__luish_internal complete [-g] line
__luish_internal default-config [--extra]
__luish_internal function-file name file [lines [dir]]
__luish_internal help [name...]
__luish_internal list-completions
__luish_internal plugin subcommand [arg...]
__luish_internal print [arg...]
__luish_internal print-git-rev
__luish_internal print-git-rev-short
__luish_internal savestate
__luish_internal style [arg...]
__luish_internal vared [arg...]
__luish_internal where [-a] [name...]
```

Run one of luish's own commands.

luish's own commands are subcommands of this built-in, so that they don't
take names that scripts might use for something else.

`bindkey`
: Show or change the line editor's key bindings (see `help bindkey`).

`check-cache`
: Check the startup caches (all of this host's, or those named): run the
  startup files again, in a new shell started as the one that built the
  cache, and compare the result with what the cache restores. Show when
  each cache was generated and last checked (in local time), and what
  differs. A cache that is up to date is touched; one that differs is
  rebuilt. With `-q` (`--quiet`), show only the caches that were rebuilt.
  The status is 0 if all were up to date, 1 if any was rebuilt, 2 on
  errors.

`clipcopy`
: Put text on the clipboard through the terminal (see `help clipcopy`).

`complete`
: Print what Tab offers for the last word of `line`, as the line editor
  would complete it (with the completers of loaded plugins), one match per
  line: the text that replaces the word, with the space or `/` that ends a
  single match, then a tab and the match's description, if it has one. The
  matches are in the menu's order; with `-g`, the heading of each group
  (`HEADING:`) is printed before its matches. The status is 1 if there are
  no matches, or if a completer failed. It works in any shell, for example
  to test a completer from a script.

`default-config`
: Print the recommended `config.toml`, as luish offers to write it the
  first time it runs and as the install script writes it, with the
  luish-extra plugins (completion for more commands, and colour
  schemes). `--extra`, which used to add them, is accepted and does
  nothing.

`function-file`
: Record that the function `name` was defined in `file`, which is then
  `BASH_SOURCE` while it runs and named in its error messages. The state
  that `savestate` prints uses it, since reading it back defines the
  functions again: `lines` are the line numbers of the body in `file` (each
  as the difference from the one before, separated by commas), which its
  text written again doesn't have, and `dir` the directory that a relative
  `file` is in. Without `lines` (or if they don't fit the body), errors
  name no line. The status is 1 if there is no such function, 2 if `lines`
  has characters other than digits, `,` and `-`.

`help`
: Show help for built-in commands (see `help help`).

`list-completions`
: Print the commands that the extensions of loaded plugins provide
  completers for, sorted, one per line: the command (`-default-` for the
  completer of commands that have none of their own), then a tab and the
  name of the plugin.

`plugin`
: Load, list, unload and fetch plugins (see `help plugin`).

`print`
: Write the arguments, as zsh's `print` (see `help print`).

`print-git-rev`, `print-git-rev-short`
: Print the git revision luish was built from (the full or abbreviated
  hash), with `-dirty` if its sources differed from it, or `unknown` if it
  wasn't built from a git checkout.

`savestate`
: Print commands that recreate the state of the shell when read back with
  `.`: the working directory, the file mode mask, variables (with their
  `export` and `readonly` attributes), traps, functions, aliases, loaded
  plugins, key bindings changed with `bindkey`, styles and colour schemes,
  and options. Restoring adds to the current state: nothing is unset.

`style`
: Show or change styles and colour schemes (see `help style`).

`vared`
: Edit a variable's value with the line editor (see `help vared`).

`where`
: Show where variables were set, while variable tracing is on (see
  `help where`).

A missing or unknown subcommand is an error with exit status 2.
