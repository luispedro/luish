//! The `toml` module: fallible TOML parsing directly into Rhai values
//! (`toml::parse`, `toml::read_file`), backed by `toml-span`.
//!
//! Accepts any valid TOML document (returning a Rhai map whose nested tables,
//! arrays, strings, integers, floats and booleans map directly to Rhai
//! values) and returns `()` on any parse error or unreadable file.

use rhai::{Array, Dynamic, Map, Module};
use toml_span::value::{Value, ValueInner};

use super::rhai::{RhaiResult, to_shell};

/// Maximum nesting depth of tables and arrays, to prevent stack overflow on
/// malicious or malformed input.
const MAX_DEPTH: usize = 128;

/// Checks that `[` / `{` nesting and dotted key paths outside strings and
/// comments stay within `MAX_DEPTH`, since `toml_span::parse` (and dropping
/// its `ValueInner::Table` tree) recurses on inline tables, arrays, and
/// dotted keys without its own depth bound.
fn within_depth_limit(src: &str) -> bool {
    let b = src.as_bytes();
    let mut i = 0;
    let mut brace_depth: usize = 0;
    let mut active_dots: usize = 0;
    let mut cur_dots: usize = 0;
    let mut dot_stack: Vec<usize> = Vec::new();
    let limit = MAX_DEPTH + 4;
    while i < b.len() {
        match b[i] {
            b'#' => {
                i += 1;
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' if b[i..].starts_with(b"\"\"\"") => {
                i += 3;
                while i < b.len() {
                    if b[i] == b'\\' {
                        i = (i + 2).min(b.len());
                    } else if b[i..].starts_with(b"\"\"\"") {
                        let start = i;
                        while i < b.len() && b[i] == b'"' && i - start < 5 {
                            i += 1;
                        }
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'\n' {
                    if b[i] == b'\\' {
                        i = (i + 2).min(b.len());
                    } else if b[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'\'' if b[i..].starts_with(b"'''") => {
                i += 3;
                while i < b.len() {
                    if b[i..].starts_with(b"'''") {
                        let start = i;
                        while i < b.len() && b[i] == b'\'' && i - start < 5 {
                            i += 1;
                        }
                        break;
                    }
                    i += 1;
                }
            }
            b'\'' => {
                i += 1;
                while i < b.len() && b[i] != b'\n' {
                    if b[i] == b'\'' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'.' => {
                cur_dots += 1;
                if brace_depth + active_dots + cur_dots > limit {
                    return false;
                }
                i += 1;
            }
            b'[' | b'{' => {
                dot_stack.push(cur_dots);
                active_dots += cur_dots;
                cur_dots = 0;
                brace_depth += 1;
                if brace_depth + active_dots > limit {
                    return false;
                }
                i += 1;
            }
            b']' | b'}' => {
                brace_depth = brace_depth.saturating_sub(1);
                cur_dots = 0;
                if let Some(d) = dot_stack.pop() {
                    active_dots -= d;
                }
                i += 1;
            }
            b',' | b'\n' | b'\r' => {
                cur_dots = 0;
                i += 1;
            }
            _ => i += 1,
        }
    }
    true
}

fn to_dynamic(mut val: Value<'_>, depth: usize) -> Option<Dynamic> {
    match val.take() {
        ValueInner::String(s) => Some(Dynamic::from(s.into_owned())),
        ValueInner::Integer(n) => Some(Dynamic::from(n)),
        ValueInner::Float(f) => Some(Dynamic::from(f)),
        ValueInner::Boolean(b) => Some(Dynamic::from(b)),
        ValueInner::Array(items) => {
            if depth >= MAX_DEPTH {
                return None;
            }
            let mut arr = Array::with_capacity(items.len());
            for item in items {
                arr.push(to_dynamic(item, depth + 1)?);
            }
            Some(Dynamic::from_array(arr))
        }
        ValueInner::Table(table) => {
            if depth >= MAX_DEPTH {
                return None;
            }
            let mut map = Map::new();
            for (k, v) in table {
                map.insert(k.name.into_owned().into(), to_dynamic(v, depth + 1)?);
            }
            Some(Dynamic::from_map(map))
        }
    }
}

/// Parses a TOML document into a Rhai map, returning `None` on any syntax
/// error or excessive nesting.
pub fn parse(src: &str) -> Option<Dynamic> {
    if !within_depth_limit(src) {
        return None;
    }
    let root = toml_span::parse(src).ok()?;
    to_dynamic(root, 0)
}

fn read_file(path: &str) -> RhaiResult<Dynamic> {
    let path = to_shell(path)?;
    let Some(bytes) = super::fs::read(&path) else {
        return Ok(Dynamic::UNIT);
    };
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(parse)
        .unwrap_or(Dynamic::UNIT))
}

pub fn module() -> Module {
    let mut m = Module::new();
    m.set_native_fn("parse", |text: &str| Ok(parse(text).unwrap_or(Dynamic::UNIT)));
    m.set_native_fn("read_file", read_file);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_scalars() {
        assert!(parse("").unwrap().cast::<Map>().is_empty());
        assert!(parse("# just a comment\n   \n").unwrap().cast::<Map>().is_empty());

        let doc = r#"
str = "hello\nworld"
lit = 'c:\path'
ml = """
line1
"quoted"
"""
int = 42
neg = -1_000
hex = 0xdead_beef
flt = 2.5
inf_v = inf
nan_v = nan
ok = true
no = false
"#;
        let m = parse(doc).unwrap().cast::<Map>();
        assert_eq!(m["str"].clone().cast::<String>(), "hello\nworld");
        assert_eq!(m["lit"].clone().cast::<String>(), r"c:\path");
        assert_eq!(m["ml"].clone().cast::<String>(), "line1\n\"quoted\"\n");
        assert_eq!(m["int"].clone().cast::<i64>(), 42);
        assert_eq!(m["neg"].clone().cast::<i64>(), -1000);
        assert_eq!(m["hex"].clone().cast::<i64>(), 0xdead_beef);
        assert_eq!(m["flt"].clone().cast::<f64>(), 2.5);
        assert!(m["inf_v"].clone().cast::<f64>().is_infinite());
        assert!(m["nan_v"].clone().cast::<f64>().is_nan());
        assert!(m["ok"].clone().cast::<bool>());
        assert!(!m["no"].clone().cast::<bool>());
    }

    #[test]
    fn tables_arrays_and_inline() {
        let doc = r#"
a.b.c = 7
inline = { cmd = "cargo test", env = { RUST_LOG = "info" } }

[package]
name = "luish"
keywords = ["shell", "posix"]

[[bin]]
name = "luish"
path = "src/main.rs"

[[bin]]
name = "helper"
"#;
        let m = parse(doc).unwrap().cast::<Map>();
        let a = m["a"].clone().cast::<Map>();
        let b = a["b"].clone().cast::<Map>();
        assert_eq!(b["c"].clone().cast::<i64>(), 7);

        let inline = m["inline"].clone().cast::<Map>();
        assert_eq!(inline["cmd"].clone().cast::<String>(), "cargo test");
        assert_eq!(
            inline["env"].clone().cast::<Map>()["RUST_LOG"].clone().cast::<String>(),
            "info"
        );

        let pkg = m["package"].clone().cast::<Map>();
        assert_eq!(pkg["name"].clone().cast::<String>(), "luish");
        let kw = pkg["keywords"].clone().cast::<Array>();
        assert_eq!(kw.len(), 2);
        assert_eq!(kw[0].clone().cast::<String>(), "shell");

        let bins = m["bin"].clone().cast::<Array>();
        assert_eq!(bins.len(), 2);
        assert_eq!(bins[0].clone().cast::<Map>()["name"].clone().cast::<String>(), "luish");
        assert_eq!(bins[1].clone().cast::<Map>()["name"].clone().cast::<String>(), "helper");
    }

    #[test]
    fn brackets_inside_strings_and_comments_do_not_trip_depth_limit() {
        let deep = "[".repeat(MAX_DEPTH * 2);
        let dots = "a.".repeat(MAX_DEPTH * 2);
        let floats = vec!["1.5"; MAX_DEPTH * 2].join(", ");
        let doc = format!(
            "# {deep} {dots}\na = \"{deep}\"\nb = '{deep}'\nc = \"\"\"\"{deep}\"\"\"\"\nd = ''''{deep}''''\n\"{dots}\" = [{floats}]\n"
        );
        let m = parse(&doc).unwrap().cast::<Map>();
        assert_eq!(m["a"].clone().cast::<String>(), deep);
        assert_eq!(m["b"].clone().cast::<String>(), deep);
        assert_eq!(m["c"].clone().cast::<String>(), format!("\"{deep}\""));
        assert_eq!(m["d"].clone().cast::<String>(), format!("'{deep}'"));
        assert_eq!(m[dots.as_str()].clone().cast::<Array>().len(), MAX_DEPTH * 2);
    }

    #[test]
    fn rejects_invalid_toml() {
        let bad = [
            "a =",
            "= 1",
            "a = [1, 2",
            "a = { b = 1",
            "[unclosed",
            "a = 1\na = 2",
            "a = \"unterminated",
            "a = 1979-05-27T07:32:00Z", // toml-span does not support datetimes
        ];
        for s in bad {
            assert!(parse(s).is_none(), "expected None for {s:?}");
        }
    }

    #[test]
    fn depth_limit() {
        // Root table is depth 0; 127 nested arrays reach depth 127 (< 128).
        let ok = format!("a = {}{}", "[".repeat(MAX_DEPTH - 1), "]".repeat(MAX_DEPTH - 1));
        assert!(parse(&ok).is_some());
        let too_deep = format!("a = {}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(&too_deep).is_none());
        let huge = format!("a = {}{}", "[".repeat(5000), "]".repeat(5000));
        assert!(parse(&huge).is_none());
        // Deep dotted key chains and headers are rejected before toml_span::parse
        // (avoiding stack overflow in recursive dotted-key insertion and Drop).
        let dotted = format!(
            "{} = 1",
            (0..MAX_DEPTH + 1)
                .map(|i| format!("k{i}"))
                .collect::<Vec<_>>()
                .join(".")
        );
        assert!(parse(&dotted).is_none());
        let huge_dotted = format!("{}a = 1", "a.".repeat(50_000));
        assert!(parse(&huge_dotted).is_none());
        let huge_header = format!("[{}a]", "a.".repeat(50_000));
        assert!(parse(&huge_header).is_none());
        // Nested inline tables multiplying dotted-key depth are also bounded.
        let chunk = format!("{}a = {{ ", "a.".repeat(80));
        let nested_dotted = format!("{}{}x = 1{}", chunk, chunk, " }".repeat(2));
        assert!(parse(&nested_dotted).is_none());
    }
}
