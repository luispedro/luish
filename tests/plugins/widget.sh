# Custom line-editor widgets: sh::widget(name, fn) registers widgets
# bindable via bindkey and plugin.toml [bindkey], completable for bindkey,
# persisted by savestate, and removed on plugin unload.

b() { __luish_internal bindkey "$@"; }
err() { head -n 1 | sed 's/^[^:]*: [0-9]*: //; s/ (line.*//'; }

echo '--- register, bind, list, complete'
__luish_internal plugin load -c '
sh::widget("toggle-sudo", |s| {
    if s.buffer.starts_with("sudo ") { s.buffer.sub_string(5) } else { "sudo " + s.buffer }
});
sh::widget("insert_date:utc", || #{insert: "2026-01-01"});
' w
b '^X^S' toggle-sudo
b '^X^D' insert_date:utc
b '^X^S'
b -L '^X^D'
__luish_internal complete "bindkey '^X' toggle-" | tr -d ' '
__luish_internal complete "bindkey '^X' insert_date" | tr -d ' '

echo '--- savestate restores plugin before binding'
__luish_internal savestate > state
grep '^__luish_internal bindkey' state
$SH -c '. ./state; __luish_internal bindkey "^X^S"; __luish_internal bindkey "^X^D"'

echo '--- validation errors'
__luish_internal plugin load -c 'sh::widget("", || ());' bad1 2>&1 | err
__luish_internal plugin load -c 'sh::widget("-lead", || ());' bad2 2>&1 | err
__luish_internal plugin load -c 'sh::widget("has space", || ());' bad3 2>&1 | err
__luish_internal plugin load -c 'sh::widget("undo", || ());' bad4 2>&1 | err
__luish_internal plugin run -c 'sh::widget("ephemeral", || ());' 2>&1 | err

echo '--- unload removes widget from bindkey and completion'
__luish_internal plugin unload w
b '^X^T' toggle-sudo 2>&1 | err
__luish_internal complete "bindkey '^X' toggle-"

echo '--- plugin.toml [bindkey] binds widget registered by extension.rhai'
mkdir -p "$HOME/.config/luish/plugins/pw"
cat > "$HOME/.config/luish/plugins/pw/extension.rhai" <<'EOF'
sh::widget("pw-greet", |s| "echo hi " + s.buffer);
EOF
cat > "$HOME/.config/luish/plugins/pw/plugin.toml" <<'EOF'
[bindkey]
"Ctrl-X Ctrl-G" = "pw-greet"
EOF
$SH -i -c '__luish_internal plugin load pw; bindkey "^X^G"' 2>&1 | grep -v 'job control'
