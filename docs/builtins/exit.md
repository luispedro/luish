# `exit`

```text
exit [n]
```

Exit the shell.

The exit status is `n`, or that of the last command run if `n` is not given.
In a trap's action, `exit` without `n` uses the status from before the trap
ran. A trap on `EXIT` runs first. In an interactive shell with stopped jobs, or
running ones (with `jobs.check_running`, on by default; see `setopt`),
`exit` only warns about them the first time, listing the jobs as `jobs`
does; exiting again right away works, and then sends SIGHUP to the jobs
(with `jobs.hup`, also on by default). With `editor.autosuggest`, the next
line then suggests `fg` for a stopped job, or `disown -r` for running ones,
which keeps them running after the shell exits (see `disown`).
