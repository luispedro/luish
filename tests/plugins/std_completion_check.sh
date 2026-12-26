# Static validation of std.completion specs with lib::check_spec, plus
# spot checks for fixed specs (apt-get dist-upgrade, find -xtype, cmake -Werror,
# sed -i, zstd --fast, htop -H).
__luish_internal plugin load "$STD_PLUGINS/completion"

cat > check.rhai <<'R'
import "@std/completion/lib" as lib;

// All static specs (excluding dynamic -h probes cargo, rustup, uv, pixi).
let mods = #{
    specs: [
        "cat", "ls", "cp", "mv", "rm", "mkdir", "ln", "touch", "chmod", "chown", "chgrp", "head", "tail", "wc",
        "sort", "uniq", "cut", "du", "df", "stat", "tee", "readlink", "realpath", "basename", "dirname", "date",
        "dd", "install", "mktemp", "nl", "od", "paste", "comm", "join", "tr", "seq", "shuf", "split", "tac",
        "truncate", "md5sum", "sha1sum", "sha224sum", "sha256sum", "sha384sum", "sha512sum", "b2sum", "base64",
        "base32", "shred", "rmdir", "uname", "id", "fold", "grep", "egrep", "fgrep", "diff", "cmp", "diff3",
        "sdiff", "tar", "make", "rsync", "man", "ssh", "scp", "sftp", "pkill", "pgrep", "killall",
    ],
    shells: ["luish", "sh", "dash", "bash", "zsh"],
    builtins: [
        "alias", "unalias", "bindkey", "cd", "chdir", "pushd", "popd", "dirs", "echo", "fc", "hash", "jobs", "pwd",
        "read", "umask", "unset", "export", "readonly", "local", "typeset", "declare", "print", "ulimit", "test",
        "[", "set", "vared",
    ],
    tools: [
        "find", "fd", "fdfind", "locate", "plocate", "mlocate", "sed", "awk", "nawk", "mawk", "gawk", "jq", "rg",
        "less", "more", "file", "ldd", "patch", "tree", "gzip", "gunzip", "zcat", "xz", "lzma", "unxz", "xzcat",
        "unlzma", "lzcat", "zstd", "unzstd", "zstdcat", "bzip2", "bunzip2", "bzcat", "zip", "unzip",
    ],
    system: [
        "systemctl", "journalctl", "loginctl", "ps", "top", "htop", "lsof", "strace", "mount", "umount", "lsblk",
        "dmesg", "free", "tmux",
    ],
    net: [
        "curl", "wget", "ip", "ss", "ping", "ping6", "dig", "ssh-add", "ssh-keygen", "ssh-copy-id", "gpg", "gpg2",
        "openssl",
    ],
    dev: [
        "go", "gcc", "g++", "cc", "c++", "clang", "clang++", "cmake", "meson", "ninja", "gdb", "python", "python3",
        "sqlite3", "vim", "vi", "view", "vimdiff", "gvim", "rvim", "nvim", "nano", "emacs", "emacsclient",
    ],
    langs: ["pip", "pip3", "conda", "mamba", "micromamba", "npm", "npx", "yarn", "pnpm"],
    packages: [
        "apt", "apt-get", "apt-cache", "apt-mark", "dpkg", "dnf", "dnf5", "yum", "rpm", "pacman", "zypper", "apk",
        "brew", "snap", "flatpak",
    ],
};

let issues = [];
for m in mods.keys() {
    let mp = "@std/completion/" + m;
    import mp as mod_s;
    for cmd in mods[m] {
        for w in lib::check_spec(mod_s::spec(cmd)) {
            // File-taking options intentionally rely on the default ("files").
            if !w.contains("is missing from values") {
                issues.push(`${m}/${cmd}: ${w}`);
            }
        }
    }
}
print(`structural issues: ${issues.len()}`);
for i in issues {
    print(i);
}
R
__luish_internal plugin run ./check.rhai

touch dummy.txt
c() {
    echo "--- $1"
    __luish_internal complete "$1"
    echo "status $?"
}
c 'apt-get dist-upgrade '
c 'find . -xtype l'
c 'cmake -Werror='
c 'sed --in-place='
c 'zstd --fast='
c 'htop --highlight-changes='
