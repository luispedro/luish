# Candidate `display` and `kind` fields in plugin completers.
cat > meta.rhai <<'R'
sh::completer("meta", |words, i| {
    let cur = words[i];
    if cur == "bad" {
        return [#{value: "bad", kind: "unknown"}];
    }
    [
        #{value: "src/", display: "src/", suffix: "", kind: "dir", desc: "source dir"},
        #{value: "bin/tool", display: "tool", kind: "executable", desc: "runner"},
        #{value: "README.md", kind: "plain"},
    ]
});
R
__luish_internal plugin load ./meta.rhai
__luish_internal complete 'meta '
echo "ok: $?"
__luish_internal complete 'meta bad'
echo "bad: $?"
