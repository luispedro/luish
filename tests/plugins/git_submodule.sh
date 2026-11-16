# Completion for `git submodule` (std/completion): its commands, the options
# of each (which git doesn't list), and the submodules' paths, relative to
# the current directory and one directory at a time.
export GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@b GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@b
__luish_internal plugin load "$STD_PLUGINS/completion"
c() {
    echo "--- $1"
    __luish_internal complete -g "$1"
    echo "status $?"
}
g() { git -c protocol.file.allow=always "$@" >/dev/null 2>&1; }
g init -b main lib && (cd lib && echo x > f && g add f && g commit -m x)
g init -b main r
cd r
echo 1 > tracked && g add tracked && g commit -m one
g submodule add ../lib ext/lib
g submodule add ../lib other
g commit -m subs
echo "=== commands"
c 'git submodule '
c 'git submodule u'
c 'git submodule --quiet st'
echo "=== submodules"
c 'git submodule update '
c 'git submodule update --init '
c 'git submodule update ext/'
c 'git submodule set-url other '
c 'git submodule summary '
echo "=== options and their values"
c 'git submodule --'
c 'git submodule deinit --'
c 'git submodule add -b '
c 'git submodule add -b x --name y '
echo "=== in a subdirectory"
cd ext
c 'git submodule status '
