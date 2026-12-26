# The json module: fallible RFC 8259 parsing of any JSON value and files.
cat > data.json <<'J'
{"name": "luish", "items": [1, 2.5, true, false, null, "a\nb\u00e9\uD83D\uDE00"]}
J
cat > array.json <<'J'
[{"id": 1}, {"id": 2}]
J
printf '{truncated' > broken.json
printf '{"bad": "\377"}' > nonutf8.json
mkdir dir

cat > test_json.rhai <<'P'
let obj = json::parse(`{"a": 1, "b": [true, false, null, "x"], "c": {"d": -3.5}}`);
print(`obj: ${obj.a} ${obj.b.len()} ${obj.b[0]} ${obj.b[1]} ${obj.b[2] == ()} ${obj.b[3]} ${obj.c.d}`);

// Top-level arrays and primitives work directly.
let arr = json::parse(`[10, 20, 30]`);
print(`arr: ${arr[0]} ${arr[1]} ${arr[2]}`);
print(`prim: ${json::parse(`"hi"`)} ${json::parse("42")} ${json::parse("true")} ${json::parse("false")} ${json::parse("null") == ()}`);

// Invalid JSON returns () without throwing.
for bad in ["", "   ", "{", "[1,]", "{\"a\": 1,}", "01", "1.", "NaN", "// comment\n{}", "{\"a\": 1} extra", "\"\\uD800\""] {
    if json::parse(bad) != () {
        print(`unexpected parse of ${bad}`);
    }
}
print("invalid: ok");

// json::read_file handles valid files, arrays, broken/non-UTF-8/missing/dir.
let d = json::read_file("data.json");
print(`file: ${d.name} ${d.items.len()} ${d.items[5].contains("é")} ${d.items[5].contains("😀")}`);
let a = json::read_file("array.json");
print(`array file: ${a.len()} ${a[1].id}`);
print(`bad files: ${json::read_file("broken.json") == ()} ${json::read_file("nonutf8.json") == ()} ${json::read_file("missing.json") == ()} ${json::read_file("dir") == ()}`);
try { json::read_file("a\x00b"); } catch (e) { print(`nul: ${e}`); }

// json::stringify serializes maps, arrays and primitives, returning () on unsupported values.
let s = json::stringify(#{a: 1, b: [true, (), "hi\n\"x\""]});
let rt = json::parse(s);
print(`stringify: ${rt.a} ${rt.b[0]} ${rt.b[1] == ()} ${rt.b[2] == "hi\n\"x\""}`);
print(`stringify prims: ${json::stringify(())} ${json::stringify(42)} ${json::stringify(false)}`);
print(`stringify bad: ${json::stringify(timestamp()) == ()} ${json::stringify(0.0 / 0.0) == ()}`);
P
__luish_internal plugin load ./test_json.rhai
echo "load: $?"
