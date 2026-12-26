//! The `json` module: fallible RFC 8259 JSON parsing and serialization
//! directly to and from Rhai values (`json::parse`, `json::read_file`,
//! `json::stringify`).
//!
//! Rhai's built-in `parse_json` only accepts JSON objects and throws syntax
//! errors that `try` cannot catch. These functions accept any JSON value
//! (object, array, string, number, boolean, null) and return `()` on any
//! parse/serialization error or unreadable file.

use std::fmt::Write as _;

use rhai::{Array, Dynamic, ImmutableString, Map, Module};

use super::rhai::{RhaiResult, to_shell};

/// Maximum nesting depth of arrays and objects, to prevent stack overflow on
/// malicious or malformed input.
const MAX_DEPTH: usize = 128;

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn eat_bytes(&mut self, lit: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_value(&mut self) -> Option<Dynamic> {
        self.skip_ws();
        match self.peek()? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(Dynamic::from),
            b't' => self.eat_bytes(b"true").then(|| Dynamic::from(true)),
            b'f' => self.eat_bytes(b"false").then(|| Dynamic::from(false)),
            b'n' => self.eat_bytes(b"null").then_some(Dynamic::UNIT),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    fn parse_object(&mut self) -> Option<Dynamic> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        self.pos += 1; // '{'
        self.skip_ws();
        let mut map = Map::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Some(Dynamic::from_map(map));
        }
        loop {
            if self.peek() != Some(b'"') {
                return None;
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key.into(), val);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                }
                b'}' => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(Dynamic::from_map(map));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self) -> Option<Dynamic> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        self.pos += 1; // '['
        self.skip_ws();
        let mut arr = Array::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Some(Dynamic::from_array(arr));
        }
        loop {
            let val = self.parse_value()?;
            arr.push(val);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                }
                b']' => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(Dynamic::from_array(arr));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        let mut chunk_start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            match b {
                b'"' => {
                    out.push_str(&self.src[chunk_start..self.pos]);
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    out.push_str(&self.src[chunk_start..self.pos]);
                    self.pos += 1;
                    let esc = self.peek()?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let u1 = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&u1) {
                                if !self.eat_bytes(b"\\u") {
                                    return None;
                                }
                                let u2 = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&u2) {
                                    return None;
                                }
                                let cp = 0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                                char::from_u32(cp)?
                            } else if (0xDC00..=0xDFFF).contains(&u1) {
                                return None;
                            } else {
                                char::from_u32(u1 as u32)?
                            };
                            out.push(ch);
                        }
                        _ => return None,
                    }
                    chunk_start = self.pos;
                }
                0x00..=0x1F => return None,
                _ => self.pos += 1,
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        let mut val = 0u16;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return None,
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Some(val)
    }

    fn parse_number(&mut self) -> Option<Dynamic> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek()? {
            b'0' => {
                self.pos += 1;
                if self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    return None;
                }
            }
            b'1'..=b'9' => {
                self.pos += 1;
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let s = &self.src[start..self.pos];
        if !is_float && let Ok(n) = s.parse::<i64>() {
            return Some(Dynamic::from(n));
        }
        let f = s.parse::<f64>().ok()?;
        f.is_finite().then(|| Dynamic::from(f))
    }
}

/// Parses a single RFC 8259 JSON value, returning `None` on any syntax error.
pub fn parse(src: &str) -> Option<Dynamic> {
    let mut p = Parser::new(src);
    let val = p.parse_value()?;
    p.skip_ws();
    (p.pos == p.bytes.len()).then_some(val)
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

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_value(out: &mut String, val: &Dynamic, depth: usize) -> Option<()> {
    if val.is_unit() {
        out.push_str("null");
        return Some(());
    }
    if let Ok(b) = val.as_bool() {
        out.push_str(if b { "true" } else { "false" });
        return Some(());
    }
    if let Ok(n) = val.as_int() {
        let _ = write!(out, "{n}");
        return Some(());
    }
    if let Ok(f) = val.as_float() {
        if !f.is_finite() {
            return None;
        }
        let _ = write!(out, "{f:?}");
        return Some(());
    }
    if let Ok(c) = val.as_char() {
        let mut buf = [0u8; 4];
        write_json_str(out, c.encode_utf8(&mut buf));
        return Some(());
    }
    if let Some(s) = val.read_lock::<ImmutableString>() {
        write_json_str(out, &s);
        return Some(());
    }
    if let Some(arr) = val.read_lock::<Array>() {
        if depth >= MAX_DEPTH {
            return None;
        }
        out.push('[');
        for (i, item) in arr.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write_value(out, item, depth + 1)?;
        }
        out.push(']');
        return Some(());
    }
    if let Some(map) = val.read_lock::<Map>() {
        if depth >= MAX_DEPTH {
            return None;
        }
        out.push('{');
        for (i, (k, v)) in map.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write_json_str(out, k);
            out.push(':');
            write_value(out, v, depth + 1)?;
        }
        out.push('}');
        return Some(());
    }
    None
}

/// Serializes a Rhai value as compact RFC 8259 JSON, returning `None` for
/// unsupported types, non-finite floats, or excessive nesting.
pub fn stringify(val: &Dynamic) -> Option<String> {
    let mut out = String::new();
    write_value(&mut out, val, 0)?;
    Some(out)
}

pub fn module() -> Module {
    let mut m = Module::new();
    m.set_native_fn("parse", |text: &str| Ok(parse(text).unwrap_or(Dynamic::UNIT)));
    m.set_native_fn("read_file", read_file);
    m.set_native_fn("stringify", |val: Dynamic| {
        Ok(stringify(&val).map_or(Dynamic::UNIT, Dynamic::from))
    });
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives() {
        assert!(parse("null").unwrap().is_unit());
        assert!(parse("true").unwrap().cast::<bool>());
        assert!(!parse("false").unwrap().cast::<bool>());
        assert_eq!(parse("0").unwrap().cast::<i64>(), 0);
        assert_eq!(parse("-0").unwrap().cast::<i64>(), 0);
        assert_eq!(parse("42").unwrap().cast::<i64>(), 42);
        assert_eq!(parse("-9223372036854775808").unwrap().cast::<i64>(), i64::MIN);
        assert_eq!(parse("9223372036854775807").unwrap().cast::<i64>(), i64::MAX);
        assert_eq!(parse("1.5").unwrap().cast::<f64>(), 1.5);
        assert_eq!(parse("-1e3").unwrap().cast::<f64>(), -1000.0);
        assert_eq!(parse("2.5E-2").unwrap().cast::<f64>(), 0.025);
        // Integer exceeding i64 falls back to f64.
        assert_eq!(parse("99999999999999999999").unwrap().cast::<f64>(), 1e20);
        assert_eq!(parse("  \"hello\" \n\t ").unwrap().cast::<String>(), "hello");
    }

    #[test]
    fn string_escapes_and_unicode() {
        assert_eq!(
            parse(r#""\"\\\/\b\f\n\r\t""#).unwrap().cast::<String>(),
            "\"\\/\u{0008}\u{000C}\n\r\t"
        );
        assert_eq!(parse(r#""\u0041\u00e9""#).unwrap().cast::<String>(), "Aé");
        // Surrogate pair for U+1F600 (😀)
        assert_eq!(parse(r#""\uD83D\uDE00""#).unwrap().cast::<String>(), "😀");
        assert_eq!(parse("\"héllo ✓\"").unwrap().cast::<String>(), "héllo ✓");
    }

    #[test]
    fn containers() {
        let arr = parse("[1, \"two\", true, null, [3]]").unwrap().cast::<Array>();
        assert_eq!(arr.len(), 5);
        assert_eq!(arr[0].clone().cast::<i64>(), 1);
        assert_eq!(arr[1].clone().cast::<String>(), "two");
        assert!(arr[2].clone().cast::<bool>());
        assert!(arr[3].is_unit());
        assert_eq!(arr[4].clone().cast::<Array>()[0].clone().cast::<i64>(), 3);

        let obj = parse(r#"{"a": 1, "b": {"c": [2, 3]}, "a": 9}"#).unwrap().cast::<Map>();
        assert_eq!(obj["a"].clone().cast::<i64>(), 9);
        assert_eq!(obj["b"].clone().cast::<Map>()["c"].clone().cast::<Array>().len(), 2);
        assert!(parse("{}").unwrap().cast::<Map>().is_empty());
        assert!(parse("[]").unwrap().cast::<Array>().is_empty());
    }

    #[test]
    fn rejects_invalid_json() {
        let bad = [
            "",
            "   ",
            "{",
            "}",
            "[",
            "]",
            "{\"a\": 1,}",
            "[1,]",
            "[,1]",
            "{1: 2}",
            "{'a': 1}",
            "{\"a\" 1}",
            "{\"a\": 1} extra",
            "true false",
            "tru",
            "nul",
            "01",
            "-01",
            "+1",
            "1.",
            ".5",
            "-",
            "1e",
            "1e+",
            "1e500",
            "NaN",
            "Infinity",
            "\"unterminated",
            "\"raw\nnewline\"",
            "\"raw\ttab\"",
            "\"\\x41\"",
            "\"\\u123\"",
            "\"\\uZZZZ\"",
            "\"\\uD800\"",
            "\"\\uD800abc\"",
            "\"\\uD800\\u0041\"",
            "\"\\uDC00\"",
            "// comment\n{}",
            "/* comment */ {}",
        ];
        for s in bad {
            assert!(parse(s).is_none(), "expected None for {s:?}");
        }
    }

    #[test]
    fn depth_limit() {
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(&ok).is_some());
        let too_deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse(&too_deep).is_none());
    }

    #[test]
    fn stringify_round_trips() {
        assert_eq!(stringify(&Dynamic::UNIT).as_deref(), Some("null"));
        assert_eq!(stringify(&Dynamic::from(true)).as_deref(), Some("true"));
        assert_eq!(stringify(&Dynamic::from(-42_i64)).as_deref(), Some("-42"));
        assert_eq!(stringify(&Dynamic::from(1.5_f64)).as_deref(), Some("1.5"));
        assert_eq!(
            stringify(&Dynamic::from("a\"b\\c\n\u{0001}é")).as_deref(),
            Some(r#""a\"b\\c\n\u0001é""#)
        );
        assert!(stringify(&Dynamic::from(f64::NAN)).is_none());
        assert!(stringify(&Dynamic::from(f64::INFINITY)).is_none());

        let parsed = parse(r#"{"a":1,"b":[true,null,"x\ny"],"c":{"d":2.5}}"#).unwrap();
        let text = stringify(&parsed).unwrap();
        let again = parse(&text).unwrap().cast::<Map>();
        assert_eq!(again["a"].clone().cast::<i64>(), 1);
        assert_eq!(again["b"].clone().cast::<Array>()[2].clone().cast::<String>(), "x\ny");
        assert_eq!(again["c"].clone().cast::<Map>()["d"].clone().cast::<f64>(), 2.5);
    }
}
