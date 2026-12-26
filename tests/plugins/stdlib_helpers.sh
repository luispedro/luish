# sh::env_or and Rhai string helpers (last_index_of, utf8_len).
cat > helper_mod.rhai <<'M'
fn split_last(s) {
    let i = s.last_index_of("/");
    if i < 0 { [s, s.utf8_len()] } else { [s.sub_string(i + 1), s.utf8_len()] }
}
M

cat > helpers.rhai <<'P'
import "helper_mod" as m;

// sh::env_or treats unset and empty variables as missing (like ${VAR:-fallback}).
print(`unset: ${sh::env_or("UNSET_VAR", "def")}`);
print(`empty: ${sh::env_or("EMPTY_VAR", "def")}`);
print(`set: ${sh::env_or("SET_VAR", "def")}`);
print(`unit fallback: ${sh::env_or("EMPTY_VAR", ()) == ()} ${sh::env_or("SET_VAR", ())}`);
print(`chain: ${sh::env_or("EMPTY_VAR", sh::env_or("SET_VAR", "def"))}`);

// last_index_of returns character index (matching index_of and sub_string), or -1.
let s = "héllo/world/foo";
let idx = s.last_index_of("/");
print(`last_index_of str: ${idx} [${s.sub_string(0, idx)}] [${s.sub_string(idx + 1)}]`);
print(`last_index_of char: ${s.last_index_of('/')}`);
print(`last_index_of multi: ${"a::b::c".last_index_of("::")} ${"aaa".last_index_of("aa")}`);
print(`last_index_of missing: ${s.last_index_of("z")} ${"".last_index_of("a")}`);
print(`last_index_of empty: ${"abc".last_index_of("")} ${"".last_index_of("")}`);

// utf8_len returns UTF-8 byte length (matching to_blob().len()).
for t in ["", "abc", "héllo", "a😀b", "日本語"] {
    print(`utf8_len [${t}]: len=${t.len()} utf8_len=${t.utf8_len()} eq_blob=${t.utf8_len() == t.to_blob().len()}`);
}

// Also works inside imported modules.
let r = m::split_last("dir/héllo/file.txt");
print(`module: ${r[0]} ${r[1]}`);

// Array join(sep).
print(`join empty: [${[].join(",")}]`);
print(`join one: [${["only"].join(",")}]`);
print(`join strs: [${["a", "b", "c"].join(", ")}]`);
print(`join mixed: [${[1, true, "x"].join("-")}]`);

// Shell introspection: sh::opt, sh::is_builtin, sh::is_function.
print(`opt glob.star: ${sh::opt("glob.star")} ${sh::opt("glob.no_star")}`);
sh::run("setopt glob.star");
print(`opt glob.star on: ${sh::opt("glob.star")} ${sh::opt("GLOB_STAR")} ${sh::opt("glob.no_star")}`);
print(`opt unknown: ${sh::opt("no_such_opt") == ()}`);

sh::builtin("my-rhai-cmd", |argv| {});
print(`is_builtin: ${sh::is_builtin("cd")} ${sh::is_builtin("my-rhai-cmd")} ${sh::is_builtin("my_fn")} ${sh::is_builtin("no_such_cmd")}`);
print(`is_function: ${sh::is_function("my_fn")} ${sh::is_function("cd")} ${sh::is_function("no_such_fn")}`);
P

my_fn() { :; }
unset UNSET_VAR
EMPTY_VAR=""
SET_VAR="value"
__luish_internal plugin load ./helpers.rhai
echo "load: $?"
