# `command-not-found` hook: receives argv; returning () falls through to later
# hooks and the default error; returning an int or bool handles the command,
# suppresses the default `not found` message, and sets the exit status.
cat > cnf.rhai <<'P'
sh::hook("command-not-found", |argv| {
    if argv[0] == "auto_ok" {
        print(`handled: ${argv.join(" ")}`);
        return 0;
    }
    if argv[0] == "suggest_me" {
        print(`try installing ${argv[0]}`);
        return 127;
    }
    if argv[0] == "recurse_test" {
        // Re-entrancy guard prevents infinite recursion on missing commands inside the hook.
        let s = sh::run("inner_missing_cmd 2>/dev/null");
        print(`inner status: ${s}`);
        return 42;
    }
    // Observer: returns () so next hook or default handler runs.
    if argv[0] == "fallthrough_cmd" {
        print(`saw: ${argv[0]}`);
    }
});

sh::hook("command-not-found", |argv| {
    if argv[0] == "second_handler" {
        print(`second: ${argv[0]}`);
        return false;
    }
});
P

__luish_internal plugin load ./cnf.rhai

auto_ok one two
echo "status: $?"

suggest_me arg
echo "status: $?"

recurse_test
echo "status: $?"

second_handler
echo "status: $?"

fallthrough_cmd 2>err1
echo "status: $?"
grep -q "fallthrough_cmd: not found" err1 && echo "default message shown"

# Paths with `/` do not trigger command-not-found hooks.
./no_such_path 2>err2
echo "slash status: $?"
grep -q "no_such_path: not found" err2 && echo "slash default shown"

# sh::capture does not trigger command-not-found hooks.
__luish_internal plugin run -c '
let r = sh::capture(["auto_ok"]);
print(`capture: ${r.status} [${r.out}]`);
'
