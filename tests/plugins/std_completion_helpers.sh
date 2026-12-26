# Tests for @std/completion/help, @std/completion/kinds combinators,
# layered values lookup, inherited args, help_subcommand, kind ctx scanning,
# and lib::check_spec.
C=$HOME/.config/luish
P=myplug
mkdir -p "$C" "$P" bin data/sub data/__pycache__
printf '[plugins.available]\nstd = { path = "%s" }\n' "$STD_PLUGINS" > "$C/config.toml"
printf '[dependencies]\nstd.completion = "*"\n' > "$P/plugin.toml"

# Fake CLI tools in PATH for testing @std/completion/help.
cat > bin/faketool <<'SH'
#!/bin/sh
case "$*" in
    "-h")
        printf 'Usage: faketool [OPTIONS] <COMMAND>\n\nCommands:\n  run   Run a job\n  grp   Nested group\n  help  Print help\n\nOptions:\n  -v, --verbose  Verbose output\n'
        ;;
    "run -h")
        printf 'Options:\n  -f, --format FMT  Format [possible values: json, yaml]\n  -o, --output FILE  Output file\n'
        ;;
    "grp -h")
        printf 'Commands:\n  alpha  First nested cmd\n  beta   Second nested cmd\n  help   Nested help\n'
        ;;
    "grp alpha -h")
        printf 'Options:\n  -n NUM  Count\n'
        ;;
    "help -h")
        printf 'SHOULD_NOT_BE_CALLED\n' >&2
        exit 1
        ;;
    *)
        exit 1
        ;;
esac
SH
cat > bin/stderrtool <<'SH'
#!/bin/sh
case "$*" in
    "--help")
        printf 'Available modules:\n  align\tAlign sequences\n  index Index database\n' >&2
        ;;
esac
SH
chmod +x bin/faketool bin/stderrtool
PATH="$PWD/bin:$PATH"

touch data/a.fa data/b.fa.gz data/c.txt data/sub/d.fa dup.fa

cat > "$P/helpers.rhai" <<'X'
import "@std/completion/help" as help;
import "@std/completion/kinds" as kinds;
import "@std/completion/lib" as lib;

fn sub_spec(path, word) {
    help::sub(path, word, #{sub_spec: sh::plugin_dir() + "/helpers", help_command: true})
}

fn kind(name, cur, words, ctx) {
    switch name {
        "fasta" => kinds::with_suffix(cur, kinds::compressed([".fa"]), ["__pycache__"]),
        "fasta_or_kw" => kinds::with_words(
            kinds::with_suffix(cur, [".fa"], ["__pycache__"]),
            ["auto", ["stdin", "read standard input"], #{value: "dup.fa", desc: "should_be_skipped"}, ""],
        ),
        "comma" => kinds::comma_list(cur, [#{value: "alpha", desc: "first"}, "beta", "gamma"]),
        "sep" => kinds::sep_list(cur, "::", ["foo", "bar", "baz"]),
        "show_ctx" => [
            `args=${ctx.args}`,
            `given=${ctx.given}`,
            `c=${ctx.opt_values["-c"] ?? []}`,
            `cfg=${ctx.opt_values["--config"] ?? []}`,
            `w=${ctx.opt_values["-w"] ?? []}`,
        ],
        _ => throw `unknown kind: ${name}`,
    }
}
X

cat > "$P/extension.rhai" <<'X'
let mod_path = sh::plugin_dir() + "/helpers";

sh::completer("faketool", |words, i| {
    import "@std/completion/help" as help;
    import "@std/completion/lib" as lib;
    lib::complete(help::spec("faketool", #{sub_spec: mod_path, help_command: true}), words, i)
});

sh::completer("stderrtool", |words, i| {
    import "@std/completion/help" as help;
    import "@std/completion/lib" as lib;
    let cmds = help::commands(help::text("stderrtool", #{flag: "--help", stderr: "merge"}));
    lib::complete(#{commands: cmds}, words, i)
});

sh::completer("missingtool", |words, i| {
    import "@std/completion/help" as help;
    import "@std/completion/lib" as lib;
    let cmds = help::commands(help::text("no_such_cmd_xyz", #{}));
    lib::complete(#{commands: cmds}, words, i)
});

sh::completer("demo", |words, i| {
    import "@std/completion/lib" as lib;
    let s = #{
        opts: "-C, --config FILE  global config\n-v  verbose",
        common: "-i, --input FILE  input\n-r, --ref FILE  reference\n-c, --cfg FILE  extra config",
        values: #{"-i": ["parent_in"], "-r": ["parent_ref"], "-C": "files", "-c": "files"},
        args: [["default_pos"]],
        help_subcommand: true,
        commands: `
            inherit   inherits parent args and values
            override  overrides --input and args
            ctx       inspects scanned ctx
            kinds     exercises kind combinators
            help      show help
        `,
        subs: #{
            override: #{
                values: #{"--input": ["sub_in"]},
                args: [["custom_pos"]],
            },
            ctx: #{
                opts: "-w, --work DIR  work dir\n-x  flag",
                values: #{"-w": "dirs"},
                args: [mod_path + ":show_ctx"],
            },
            kinds: #{
                opts: "--fasta FILE  fasta\n--kw FILE  fasta or kw\n--list LIST  comma list\n--sep LIST  sep list",
                values: #{
                    "--fasta": mod_path + ":fasta",
                    "--kw": mod_path + ":fasta_or_kw",
                    "--list": mod_path + ":comma",
                    "--sep": mod_path + ":sep",
                },
            },
        },
    };
    lib::complete(s, words, i)
});

sh::completer("modecmd", |words, i| {
    import "@std/completion/lib" as lib;
    let s = #{
        opts: "-S  sync\n-i, --input FILE  input",
        values: #{"-i": ["base_in"]},
        args: [["base_arg"]],
        modes: #{
            "-S": #{
                values: #{"--input": ["mode_in"]},
            },
        },
    };
    lib::complete(s, words, i)
});

sh::builtin("run-checks", |argv| {
    import "@std/completion/kinds" as kinds;
    import "@std/completion/lib" as lib;
    import "@std/completion/help" as help;

    // XDG helpers
    print("xdg_unset_cfg=" + kinds::xdg_config());
    print("xdg_unset_data=" + kinds::xdg_data());
    print("xdg_unset_cache=" + kinds::xdg_cache());
    sh::setvar("XDG_CONFIG_HOME", "");
    sh::setvar("XDG_DATA_HOME", "relative/path");
    sh::setvar("XDG_CACHE_HOME", "/custom/cache");
    print("xdg_empty_cfg=" + kinds::xdg_config());
    print("xdg_rel_data=" + kinds::xdg_data());
    print("xdg_abs_cache=" + kinds::xdg_cache());

    // is_name
    for w in ["ok", "foo-bar_1.2", "", "-flag", "a b", "a;b", "a/b"] {
        print(`is_name(${w})=${kinds::is_name(w)}`);
    }

    // help::commands returns () when empty
    print("empty_cmds_is_unit=" + (help::commands("no indented commands here") == ()));
    print("bad_name_text=" + (help::text("faketool;bad") == ""));

    // with_words on ()
    print("with_words_unit=" + (kinds::with_words((), ["a"]) == ()));

    // check_spec: clean
    let clean = #{
        opts: "-v  verbose\n-f, --file FILE  file",
        common: "-r, --ref FILE  ref",
        values: #{"-f": "files", "-r": "files"},
        commands: "run, r  run it",
        subs: #{
            run: #{
                opts: "-n NUM  count",
                values: #{"-n": "none", "--ref": ["override_ref"]},
                args: ["dirs"],
            },
        },
    };
    print("clean_warnings=" + lib::check_spec(clean).len());

    // check_spec: guess_values suppresses missing-value warnings
    let guessed = #{opts: "-n NUM  count", guess_values: true};
    print("guessed_warnings=" + lib::check_spec(guessed).len());

    // check_spec: catches every class of issue
    let bad = #{
        opts: "-a, --alpha X  alpha\n-b Y  beta",
        values: #{"-a": "files", "--alpha": "dirs"},
        args: ["bogus_kind"],
        args_if: #{"--ghost": ["files"]},
        commands: "run, r  run it",
        subs: #{
            r: #{opts: "-z Z  z", values: #{"--dead": "files"}},
        },
    };
    for w in lib::check_spec(bad) {
        print("warn: " + w);
    }

    let bad_sub = #{opts: "-x  x", subs: #{foo: #{}}};
    for w in lib::check_spec(bad_sub) {
        print("warn2: " + w);
    }

    let bad_mode = #{opts: "-S  sync", modes: #{"-Q": #{}}};
    for w in lib::check_spec(bad_mode) {
        print("warn3: " + w);
    }

    let parent_dead = #{
        commands: "run  run it",
        values: #{"--sub-opt": "none", "--typo": "none"},
        subs: #{run: #{opts: "--sub-opt VAL  val"}},
    };
    for w in lib::check_spec(parent_dead) {
        print("warn4: " + w);
    }
});
X

c() {
    echo "--- $1"
    __luish_internal complete "$1"
}

__luish_internal plugin load "./$P"
echo "load $?"

echo "=== help module"
c 'faketool '
c 'faketool run --format='
c 'faketool help '
c 'faketool help run '
c 'faketool grp '
c 'faketool grp help '
c 'faketool grp alpha -'
c 'stderrtool '
c 'missingtool data/'

echo "=== layered values, inherited args, help_subcommand"
c 'demo inherit -i '
c 'demo inherit --input '
c 'demo inherit '
c 'demo override -i '
c 'demo override --input '
c 'demo override -r '
c 'demo override '
c 'demo help '
c 'demo help override '
c 'modecmd -S -i '
c 'modecmd -S --input '
c 'modecmd -S '

echo "=== kind combinators"
c 'demo kinds --fasta data/'
c 'demo kinds --kw '
c 'demo kinds --kw data/'
c 'demo kinds --list '
c 'demo kinds --list alpha,'
c 'demo kinds --list alpha,be'
c 'demo kinds --sep foo::'

echo "=== ctx scanning"
c 'demo -C g.cfg -v ctx -c c1 -w workdir --cfg=c2 pos1 -- -notopt '

echo "=== unit checks"
HOME=/fakehome run-checks
