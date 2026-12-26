// Specs read from a program's own help when Tab is pressed, for programs
// whose help has a regular format: `import "@std/completion/help" as help;`.
//
// `how` is a map of how to read the help, all fields optional:
//   flag          option that prints the help (default `"-h"`)
//   stderr        `sh::capture` stderr mode (e.g. `"merge"` for tools that
//                 write help to stderr)
//   timeout       seconds before giving up (default `1.5`, under luish's 2 s completion budget)
//   sub_spec      module whose `sub_spec(PATH, SUB)` completes the
//                 subcommands of PATH (e.g. `"dev"` or `sh::plugin_dir() + "/dynamic"`)
//   help_command  whether `PROG help` takes the names of the commands (clap)

import "kinds" as kinds;
import "lib" as lib;

// The help text of the command `path` (a program and its subcommands,
// separated by spaces), with COLUMNS=400 so clap doesn't wrap lines, or ""
// if any word isn't a valid name (words come from the command line). Kept
// 300 s so each Tab doesn't run the program again.
fn text(path, how) {
    let words = path.split(" ");
    for w in words {
        if !kinds::is_name(w) {
            return "";
        }
    }
    let opts = #{env: #{COLUMNS: "400"}, timeout: how.timeout ?? 1.5};
    if how.stderr != () {
        opts.stderr = how.stderr;
    }
    sh::capture_cached(300, words + [how.flag ?? "-h"], opts).out
}

fn text(path) {
    text(path, #{})
}

// The commands listed in `text`, as the `commands` table of a spec: its
// indented lines `NAME DESCRIPTION`, with any spaces or tabs between, under
// any heading. Returns () if none are found so `lib::complete` falls back to
// filenames instead of offering no matches.
fn commands(text) {
    let table = "";
    for line in text.split("\n") {
        if !line.starts_with(" ") && !line.starts_with("\t") {
            continue;
        }
        let t = line;
        t.trim();
        let gap = -1;
        let j = 0;
        for c in t.chars() {
            if c == ' ' || c == '\t' {
                gap = j;
                break;
            }
            j += 1;
        }
        if gap <= 0 {
            continue;
        }
        let name = t.sub_string(0, gap);
        let desc = t.sub_string(gap);
        desc.trim();
        if kinds::is_name(name) && desc != "" {
            table += "  " + name + "  " + desc + "\n";
        }
    }
    if table == "" {
        return ();
    }
    lib::help_spec("Commands:\n" + table).commands
}

// The spec of the command `path` from its help, with `guess_values: true`,
// and `sub_spec` / `help_subcommand` set when `how` asks for them.
fn spec(path, how) {
    let s = lib::help_spec(text(path, how));
    s.guess_values = true;
    if how.sub_spec != () {
        s.sub_spec = how.sub_spec + ":" + path;
    }
    if how.help_command == true {
        s.help_subcommand = true;
    }
    s
}

fn spec(path) {
    spec(path, #{})
}

// The spec of the subcommand `word` of `path`, read from its help, or () if
// it has neither options nor subcommands.
fn sub(path, word, how) {
    if how.help_command == true && word == "help" {
        let names = lib::parse_commands(lib::help_spec(text(path, how)).commands ?? "")
            .map(|c| #{value: c.names[0], desc: c.desc});
        return #{args: [names, "none"]};
    }
    let s = spec(path + " " + word, how);
    if s.opts == "" && s.commands == () {
        return ();
    }
    if s.commands == () {
        s.remove("sub_spec");
    }
    s
}

fn sub(path, word) {
    sub(path, word, #{})
}
