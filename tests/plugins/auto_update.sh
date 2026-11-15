# The automatic checks for plugin updates: the fetch that interactive shells
# start in the background (`__luish_internal plugin auto-fetch FREQ`) runs
# `plugin fetch -q` only if the last fetch is older than FREQ and the last
# attempt older than FREQ or three hours (whichever is shorter), and not
# while another holds the lock. The settings, in config.toml and with
# setopt, are checked. (Telling of updates and asking: tests/interactive.rs.)
export GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@b
export GIT_AUTHOR_DATE='2026-01-01T00:00:00Z' GIT_COMMITTER_DATE='2026-01-01T00:00:00Z'
C=$HOME/.config/luish
P=$HOME/.cache/luish/plugins
mkdir -p "$C" single
cmd() { $SH -c "$1" 2>&1 | sed "s|$SH|luish|; s|$HOME|~|g"; }
commit() { (cd "$1" && git add -A && git commit -qm "$2"); }
echo 'echo "single v1"' > single/init.lsh
(cd single && git init -q -b main) && commit single one
cat > "$C/config.toml" <<X
[plugins.enabled]
single = { git = "file://$HOME/single", branch = "main" }
X
cmd '__luish_internal plugin sync -q; echo "status $?"'
# Whether each file was written in the last minute.
state() {
    for f in updates.toml auto-fetch.attempt; do
        if [ -n "$(find "$P/$f" -mmin -1 2>/dev/null)" ]; then
            echo "  $f: now"
        elif [ -e "$P/$f" ]; then
            echo "  $f: before"
        else
            echo "  $f: none"
        fi
    done
}
written() { touch -d "$2 ago" "$P/$1"; }
fetch() {
    $SH -c "__luish_internal plugin auto-fetch $1" >/dev/null 2>&1
    echo "status $?"
    state
}
echo '--- never fetched: fetches'
fetch 7d
echo '--- fetched within the frequency: nothing'
written updates.toml '2 days'
written auto-fetch.attempt '2 days'
fetch 7d
echo '--- fetched before that: fetches'
written updates.toml '8 days'
written auto-fetch.attempt '8 days'
fetch 7d
echo '--- a failed attempt holds the next back for three hours'
mv single single.away
written updates.toml '8 days'
written auto-fetch.attempt '8 days'
fetch 7d
written auto-fetch.attempt '2 hours'
fetch 7d
written auto-fetch.attempt '4 hours'
fetch 7d
echo '--- or for the frequency, if shorter'
written auto-fetch.attempt '2 hours'
fetch 1h
mv single.away single
echo '--- not while another fetch holds the lock'
written updates.toml '8 days'
written auto-fetch.attempt '8 days'
flock "$P/auto-fetch.lock" $SH -c '__luish_internal plugin auto-fetch 7d' >/dev/null 2>&1
echo "status $?"
state
fetch 7d
echo '--- what it found'
echo 'echo "single v2"' > single/init.lsh
commit single two
written updates.toml '8 days'
written auto-fetch.attempt '8 days'
fetch 7d
sed "s|$HOME|~|g" "$P/updates.toml"
echo '--- the settings'
cmd 'setopt auto_update.plugins=sometimes; echo "status $?"'
cmd 'setopt auto_update.frequency=7x; echo "status $?"'
cmd 'setopt auto_update.plugins=notify auto_update.frequency=2w; setopt -p auto_update'
cat >> "$C/config.toml" <<X

[options.auto_update]
plugins = "always"
frequency = 7
X
$SH -i -c 'setopt -p auto_update' 2>&1 | grep -v 'job control' | sed "s|$SH|luish|; s|$HOME|~|g"
