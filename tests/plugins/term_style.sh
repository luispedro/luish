# sh::isatty, sh::term_size, and the style module.
__luish_internal style myplug.ok 'bold green'
__luish_internal style myplug.warn 'yellow'

cat > test_term_style.rhai <<'P'
// In a non-TTY test harness, isatty is false and term_size is ().
print(`isatty: ${sh::isatty(0)} ${sh::isatty(1)} ${sh::isatty(2)} ${sh::isatty(-1)}`);
print(`term_size: ${sh::term_size() == ()} ${sh::term_size(1) == ()} ${sh::term_size(-1) == ()}`);

// style::sgr resolves active scheme roles and custom plugin roles (with parent fallback).
let ok = style::sgr("myplug.ok");
let sub = style::sgr("myplug.ok.detail");
let unset = style::sgr("myplug.unset");
print(`sgr: ${ok == "\x1b[1;32m"} ${sub == ok} ${unset == ""}`);
print(`builtin role non-empty: ${style::sgr("ui.ok") != ""}`);

// style::paint returns plain text when stdout is not a terminal.
print(`paint: ${style::paint("myplug.ok", "hello")}`);

// style::scheme reports the active scheme (or () after --clear).
print(`scheme before clear: ${type_of(style::scheme())}`);
sh::run("__luish_internal style --clear");
print(`scheme after clear: ${style::scheme() == ()}`);
print(`sgr after clear: ${style::sgr("myplug.ok") == ""}`);
P
__luish_internal plugin load ./test_term_style.rhai
echo "load: $?"
