# The toml module: fallible TOML parsing of documents and files.
cat > Cargo.toml <<'T'
[package]
name = "luish"
version = "0.9.0"
publish = false

[dependencies]
rhai = { version = "1.26", optional = true }

[[bin]]
name = "luish"
path = "src/main.rs"

[[bin]]
name = "helper"
T
printf '[unclosed\n' > broken.toml
printf 'name = "\377"\n' > nonutf8.toml
mkdir dir

cat > test_toml.rhai <<'P'
let doc = toml::parse(`
a.b.c = 7
rate = 2.5
flag = true
items = ["x", "y"]
inline = { cmd = "cargo test", env = { RUST_LOG = "info" } }
`);
print(`doc: ${doc.a.b.c} ${doc.rate} ${doc.flag} ${doc.items.len()} ${doc.inline.cmd} ${doc.inline.env.RUST_LOG}`);

// Empty documents parse to an empty map.
print(`empty: ${toml::parse("").is_empty()} ${toml::parse("# comment\n").is_empty()}`);

// Invalid TOML returns () without throwing.
for bad in ["a =", "= 1", "a = [1, 2", "[unclosed", "a = 1\na = 2", "a = \"unterminated"] {
    if toml::parse(bad) != () {
        print(`unexpected parse of ${bad}`);
    }
}
print("invalid: ok");

// toml::read_file handles valid files and broken/non-UTF-8/missing/dir.
let c = toml::read_file("Cargo.toml");
print(`file: ${c["package"].name} ${c["package"].publish} ${c.dependencies.rhai.optional} ${c.bin.len()} ${c.bin[0].name} ${c.bin[1].name}`);
print(`bad files: ${toml::read_file("broken.toml") == ()} ${toml::read_file("nonutf8.toml") == ()} ${toml::read_file("missing.toml") == ()} ${toml::read_file("dir") == ()}`);
try { toml::read_file("a\x00b"); } catch (e) { print(`nul: ${e}`); }
P
__luish_internal plugin load ./test_toml.rhai
echo "load: $?"
