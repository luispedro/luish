# sh::capture_sh runs shell code in a subshell, like $(...), and returns its
# status and its output without trailing newlines.
cat > cap.rhai <<'P'
let r = sh::capture_sh("printf 'a b\n\n\n'; exit 3");
print(`status ${r.status}, out [${r.out}]`);
let r = sh::capture_sh("X=changed; echo $X; echo to-stderr >&2");
print(`out ${r.out}, X is ${sh::getvar("X")}`);
let r = sh::capture_sh("true");
print(`empty [${r.out}] ${r.status}`);
let r = sh::capture_sh("printf '\\377'");
print(`bytes ${r.out.len} ${sh::capture_sh("printf %s " + r.out + " | od -An -tx1").out}`);
P
X=kept
__luish_internal plugin load ./cap.rhai 2>/dev/null
echo "load: $? X=$X"

# sh::capture runs a program with its arguments as they are (no word is shell
# code, and a function of the same name isn't called), stdin from /dev/null,
# and stderr discarded, or as its second argument says.
printf() { echo function; }
cat > argv.rhai <<'P'
let r = sh::capture(["printf", "[%s]\n", "a b", "it's", "$X;x", "*"]);
print(`${r.status} ${r.out} err: ${"err" in r}`);
let r = sh::capture(["sh", "-c", "echo out; echo err >&2; exit 3"]);
print(`discard: ${r.status} [${r.out}]`);
let r = sh::capture(["sh", "-c", "echo out; echo err >&2; exit 3"], "return");
print(`return: ${r.status} [${r.out}] [${r.err}]`);
let r = sh::capture(["sh", "-c", "echo out; echo err >&2"], "merge");
print(`merge: [${r.out}]`);
let r = sh::capture(["sh", "-c", "echo inherited >&2; echo out"], "inherit");
print(`inherit: [${r.out}]`);
let r = sh::capture(["cat"]);
print(`stdin: [${r.out}] ${r.status}`);
let r = sh::capture(["env", "X=set", "sh", "-c", "echo $X"]);
print(`env: ${r.out}`);
let r = sh::capture(["no-such-program"], "return");
print(`missing: ${r.status} ${r.err.contains("no-such-program: not found")}`);
let r = sh::capture(["sh", "-c", "head -c 100000 /dev/zero | tr '\\0' e >&2; head -c 100000 /dev/zero | tr '\\0' o"], "return");
print(`both pipes: ${r.out.len} ${r.err.len}`);
for bad in [|| sh::capture("echo hi"), || sh::capture([]), || sh::capture([1]), || sh::capture(["true"], "bogus")] {
    try { bad.call(); } catch (e) { print(e); }
}
// Options map: env (set, override, unset, PATH), stderr, timeout.
let r = sh::capture(["sh", "-c", "echo $FOO:$BAR:${KEEP-unset}"], #{env: #{FOO: "hello", BAR: "world", KEEP: ()}});
print(`opts env: ${r.status} [${r.out}]`);
let r = sh::capture(["sh", "-c", "echo out; echo err >&2; exit 2"], #{stderr: "return", env: #{A: "1"}});
print(`opts stderr: ${r.status} [${r.out}] [${r.err}]`);
let r = sh::capture(["sh", "-c", "echo out; echo err >&2"], #{stderr: "merge"});
print(`opts merge: [${r.out}]`);
// Custom PATH in env finds executables in that PATH.
let r = sh::capture(["custom_tool"], #{env: #{PATH: sh::cwd() + "/bin"}});
print(`opts path: ${r.status} [${r.out}]`);
// Timeout kills child (and its process group) and returns status 124.
let r = sh::capture(["sh", "-c", "echo partial; sleep 30"], #{timeout: 0.15});
print(`timeout: ${r.status} [${r.out}]`);
let r = sh::capture(["sh", "-c", "echo fast"], #{timeout: 5});
print(`timeout fast: ${r.status} [${r.out}]`);
// cwd and stdin options.
let before = sh::cwd();
let r = sh::capture(["pwd"], #{cwd: "bin"});
print(`opts cwd: ${r.status} ${r.out.ends_with("/bin")} ${sh::cwd() == before}`);
let r = sh::capture(["cat"], #{stdin: "line1\nline2\n"});
print(`opts stdin: ${r.status} [${r.out}]`);
// Large stdin (> pipe buffer) works without deadlocking.
let big = "";
for i in 0..1000 { big += "01234567890123456789012345678901234567890123456789012345678901234567890123456789\n"; }
let r = sh::capture(["wc", "-c"], #{stdin: big});
let trimmed = r.out;
trimmed.trim();
print(`opts big stdin: ${r.status} ${trimmed == `${big.len()}`}`);
for bad in [
    || sh::capture(["true"], #{unknown: 1}),
    || sh::capture(["true"], #{stderr: 1}),
    || sh::capture(["true"], #{timeout: 0}),
    || sh::capture(["true"], #{timeout: -1.0}),
    || sh::capture(["true"], #{timeout: "1"}),
    || sh::capture(["true"], #{env: "bad"}),
    || sh::capture(["true"], #{env: #{A: 1}}),
    || sh::capture(["true"], #{env: #{"A=B": "1"}}),
    || sh::capture(["true"], #{cwd: 1}),
    || sh::capture(["true"], #{cwd: ""}),
    || sh::capture(["true"], #{cwd: "no-such-dir"}),
    || sh::capture(["true"], #{stdin: 1}),
] {
    try { bad.call(); } catch (e) { print(e); }
}
P
mkdir -p bin
cat > bin/custom_tool <<'T'
#!/bin/sh
echo from-custom-bin
T
chmod +x bin/custom_tool
KEEP=yes echo in | KEEP=yes __luish_internal plugin load ./argv.rhai 2>stderr
echo "load: $?"
cat stderr
