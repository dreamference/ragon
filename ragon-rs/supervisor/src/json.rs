//! A small JSON reader and writer for job requests and `record.json` (the same files the Linux
//! node's `node_job.py` reads and writes). The crate takes no dependency, so a change here never
//! touches a lock file; the values are a few dozen keys, so speed does not matter.
//!
//! Objects keep their key order (a `Vec` of pairs), numbers are `f64` (job sizes stay far below
//! 2^53; one an `f64` cannot hold keeps its text, so a rewrite never changes it), and the writer escapes control characters and leaves other characters as they are.

use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    /// A number whose value an `f64` changes (2^53 + 1, 1e400), as it was written. Only [`parse`]
    /// makes it. The text is for writing it back; its value and its truth are those of the `f64`.
    Precise(String),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sets `key` (replacing its value in place, or appending it). A no-op on a non-object.
    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Object(pairs) = self {
            match pairs.iter_mut().find(|(k, _)| k == key) {
                Some(pair) => pair.1 = value,
                None => pairs.push((key.to_string(), value)),
            }
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Precise(text) => text.parse().ok(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_f64().filter(|n| *n >= 0.0 && n.fract() == 0.0 && *n < 1.8e19).map(|n| n as u64)
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Python's truthiness, which `node_job.py` uses for optional fields. The one truth of a value:
    /// a reader of a flag calls this and never matches on the kinds itself.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(_) | Value::Precise(_) => self.as_f64() != Some(0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(pairs) => !pairs.is_empty(),
        }
    }

    pub fn str(s: impl Into<String>) -> Value {
        Value::String(s.into())
    }

    pub fn opt_str(s: Option<impl Into<String>>) -> Value {
        s.map(|s| Value::String(s.into())).unwrap_or(Value::Null)
    }

    pub fn num(n: impl Into<f64>) -> Value {
        Value::Number(n.into())
    }

    /// Compact text, as `json.dumps(..., separators)` would not matter: any JSON reader takes it.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        write_value(self, &mut out, None, 0);
        out
    }

    /// Indented text (two spaces), for files people read.
    pub fn to_json_pretty(&self) -> String {
        let mut out = String::new();
        write_value(self, &mut out, Some(2), 0);
        out.push('\n');
        out
    }
}

fn write_value(value: &Value, out: &mut String, indent: Option<usize>, depth: usize) {
    let newline = |out: &mut String, depth: usize| {
        if let Some(step) = indent {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', step * depth));
        }
    };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e17 {
                let _ = write!(out, "{}", *n as i64);
            } else if n.is_finite() {
                let _ = write!(out, "{n}");
            } else {
                out.push_str("null");
            }
        }
        Value::Precise(text) => out.push_str(text),
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                newline(out, depth + 1);
                write_value(item, out, indent, depth + 1);
            }
            newline(out, depth);
            out.push(']');
        }
        Value::Object(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (key, item)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                newline(out, depth + 1);
                write_string(key, out);
                out.push_str(": ");
                write_value(item, out, indent, depth + 1);
            }
            newline(out, depth);
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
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

/// A number's exact value: its sign, its digits without zeros at either end, and the power of ten
/// they stand at. None for text that is no number (`null`) or an exponent past an `i64`.
fn decimal(text: &str) -> Option<(bool, String, i64)> {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
        None => (text, 0),
    };
    let (negative, mantissa) = mantissa.strip_prefix('-').map_or((false, mantissa), |rest| (true, rest));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    let kept = digits.trim_end_matches('0');
    if kept.is_empty() {
        return Some((false, String::new(), 0));
    }
    let power = exponent.checked_sub(fraction.len() as i64)?.checked_add((digits.len() - kept.len()) as i64)?;
    Some((negative, kept.to_string(), power))
}

/// Whether text that parsed as an `f64` is also a JSON number: no zero before the whole part, and
/// digits on both sides of a point.
fn is_json_number(text: &str) -> bool {
    let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
    let mantissa = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, "0"));
    !whole.is_empty() && !fraction.is_empty() && (whole == "0" || !whole.starts_with('0'))
}

/// Parses one JSON value (surrounding whitespace allowed, nothing else after it).
pub fn parse(text: &str) -> Result<Value, String> {
    parse_inner(text, false)
}

/// Parses a record that may be written back, refusing unpaired UTF-16 surrogate escapes.
pub fn parse_strict_strings(text: &str) -> Result<Value, String> {
    parse_inner(text, true)
}

fn parse_inner(text: &str, reject_lone_surrogates: bool) -> Result<Value, String> {
    let mut p = Parser { bytes: text.as_bytes(), pos: 0, depth: 0, reject_lone_surrogates };
    p.skip_ws();
    let value = p.value()?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("unexpected text after the JSON value at byte {}", p.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    reject_lone_surrogates: bool,
}

const MAX_DEPTH: usize = 64;

impl Parser<'_> {
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} at byte {}", self.pos))
    }

    fn skip_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.pos) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, literal: &str) -> bool {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.bytes.get(self.pos) {
            None => self.err("unexpected end of JSON"),
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Value::String),
            Some(b't') if self.eat("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.eat("false") => Ok(Value::Bool(false)),
            Some(b'n') if self.eat("null") => Ok(Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => self.err("unexpected character"),
        }
    }

    fn nested(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { self.err("JSON nested too deeply") } else { Ok(()) }
    }

    fn object(&mut self) -> Result<Value, String> {
        self.nested()?;
        self.pos += 1;
        let mut pairs: Vec<(String, Value)> = Vec::new();
        self.skip_ws();
        if self.eat("}") {
            self.depth -= 1;
            return Ok(Value::Object(pairs));
        }
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return self.err("expected a key");
            }
            let key = self.string()?;
            self.skip_ws();
            if !self.eat(":") {
                return self.err("expected ':'");
            }
            self.skip_ws();
            let value = self.value()?;
            // A repeated key keeps the last value, as Python's json does.
            match pairs.iter_mut().find(|(k, _)| *k == key) {
                Some(pair) => pair.1 = value,
                None => pairs.push((key, value)),
            }
            self.skip_ws();
            if self.eat(",") {
                continue;
            }
            if self.eat("}") {
                self.depth -= 1;
                return Ok(Value::Object(pairs));
            }
            return self.err("expected ',' or '}'");
        }
    }

    fn array(&mut self) -> Result<Value, String> {
        self.nested()?;
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.eat("]") {
            self.depth -= 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value()?);
            self.skip_ws();
            if self.eat(",") {
                continue;
            }
            if self.eat("]") {
                self.depth -= 1;
                return Ok(Value::Array(items));
            }
            return self.err("expected ',' or ']'");
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self.bytes.get(self.pos..self.pos + 4).ok_or("unexpected end in \\u escape")?;
        let text = std::str::from_utf8(digits).map_err(|_| "bad \\u escape".to_string())?;
        // `from_str_radix` takes a leading `+`: "\\u+041" would read as `A`, which JSON does not allow.
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(format!("bad \\u escape at byte {}", self.pos));
        }
        let code = u32::from_str_radix(text, 16).map_err(|_| format!("bad \\u escape at byte {}", self.pos))?;
        self.pos += 4;
        Ok(code)
    }

    fn string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(&b) = self.bytes.get(self.pos) {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            // The input is a &str and we stopped on ASCII, so the slice is valid UTF-8.
            out.push_str(std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?);
            match self.bytes.get(self.pos) {
                None => return self.err("unterminated string"),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let escape = *self.bytes.get(self.pos).ok_or("unterminated escape")?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&first) && self.eat("\\u") {
                                let second = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return self.err("bad surrogate pair");
                                }
                                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                            } else {
                                first
                            };
                            match char::from_u32(code) {
                                Some(ch) => out.push(ch),
                                None if self.reject_lone_surrogates => return self.err("unpaired surrogate"),
                                None => out.push('\u{FFFD}'),
                            }
                        }
                        _ => return self.err("bad escape"),
                    }
                }
                Some(_) => return self.err("control character in string"),
            }
        }
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while let Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') = self.bytes.get(self.pos) {
            self.pos += 1;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        let bad = || format!("bad number {text:?} at byte {start}");
        let number = Value::Number(text.parse::<f64>().map_err(|_| bad())?);
        let exact = decimal(text);
        if exact.is_some() && exact == decimal(&number.to_json()) {
            Ok(number)
        } else if is_json_number(text) {
            Ok(Value::Precise(text.to_string()))
        } else {
            Err(bad())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_record() {
        let text = r#"{"id": "20261125-1130-abc", "command": ["sh", "-c", "echo \"hi\"\n"], "memory_bytes": 1073741824,
            "test": null, "ok": true, "nested": {"a": [1, 2.5, -3]}, "author": {"name": "Ré 😀"}}"#;
        let value = parse(text).unwrap();
        assert_eq!(value.get("id").and_then(Value::as_str), Some("20261125-1130-abc"));
        assert_eq!(value.get("memory_bytes").and_then(Value::as_u64), Some(1 << 30));
        assert_eq!(value.get("command").unwrap().as_array().unwrap()[2].as_str(), Some("echo \"hi\"\n"));
        assert_eq!(value.get("author").unwrap().get("name").unwrap().as_str(), Some("Ré 😀"));
        assert!(value.get("test").unwrap().is_null());
        assert_eq!(parse(&value.to_json()).unwrap(), value);
        assert_eq!(parse(&value.to_json_pretty()).unwrap(), value);
    }

    #[test]
    fn refuses_broken_text() {
        for bad in ["", "{", "{\"a\" 1}", "[1,]", "\"abc", "{} x", "tru", "\"a\u{1}\"", "[1 2]"] {
            assert!(parse(bad).is_err(), "{bad:?} parsed");
        }
        let deep = "[".repeat(100) + &"]".repeat(100);
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn set_replaces_in_place_and_appends() {
        let mut v = parse(r#"{"a": 1, "b": 2}"#).unwrap();
        v.set("a", Value::str("x"));
        v.set("c", Value::Null);
        assert_eq!(v.to_json(), r#"{"a": "x", "b": 2, "c": null}"#);
        assert!(!Value::str("").truthy() && Value::num(1).truthy() && !Value::Array(vec![]).truthy());
    }

    #[test]
    fn a_unicode_escape_is_four_hex_digits_and_nothing_else() {
        assert_eq!(parse(r#""\u0041""#).unwrap(), Value::str("A"));
        assert_eq!(parse(r#""\u00e9\u00E9""#).unwrap(), Value::str("éé"));
        for bad in [r#""\u+041""#, r#""\u-041""#, r#""\u 041""#, r#""\u004""#, r#""\u004g""#, r#""\u""#, r#""\u00é""#, r#""\ud83d\u+e00""#] {
            assert!(parse(bad).is_err(), "{bad} parsed");
        }
    }

    #[test]
    fn surrogates_pair_up_and_a_lone_one_becomes_the_replacement_character() {
        assert_eq!(parse(r#""\ud83d\ude00""#).unwrap(), Value::str("😀"));
        assert_eq!(parse(r#""\ud83dx""#).unwrap(), Value::str("\u{FFFD}x"), "a high surrogate with no partner");
        assert_eq!(parse(r#""\ude00""#).unwrap(), Value::str("\u{FFFD}"), "a low surrogate on its own");
        assert!(parse(r#""\ud83d\u0041""#).is_err(), "a high surrogate followed by a non-low escape");
    }

    #[test]
    fn string_escapes_and_raw_text_round_trip() {
        assert_eq!(parse(r#""a\"\\\/\b\f\n\r\tz""#).unwrap(), Value::str("a\"\\/\u{8}\u{c}\n\r\tz"));
        for bad in [r#""\x""#, r#""\"#, "\"\\", "\"a\tb\"", "\"a\nb\""] {
            assert!(parse(bad).is_err(), "{bad:?} parsed");
        }
        let tricky = Value::str("q\" b\\ n\n r\r t\t c\u{1} \u{1f} é 😀 /");
        assert_eq!(parse(&tricky.to_json()).unwrap(), tricky);
        assert_eq!(Value::str("\u{1}\u{7f}").to_json(), "\"\\u0001\u{7f}\"");
    }

    #[test]
    fn a_repeated_key_keeps_the_last_value_in_the_first_place() {
        let v = parse(r#"{"a": 1, "b": 2, "a": 3}"#).unwrap();
        assert_eq!(v, Value::Object(vec![("a".into(), Value::num(3)), ("b".into(), Value::num(2))]));
    }

    #[test]
    fn numbers_are_whole_only_when_they_are_whole_and_in_range() {
        let n = |text: &str| parse(text).unwrap().as_u64();
        assert_eq!(n("0"), Some(0));
        assert_eq!(n("-0"), Some(0));
        assert_eq!(n("12"), Some(12));
        assert_eq!(n("1e3"), Some(1000));
        assert_eq!(n("2.5"), None);
        assert_eq!(n("-1"), None);
        assert_eq!(n("1e30"), None);
        assert_eq!(n("1e999"), None, "an infinite number is not a whole number");
        assert_eq!(parse("-12.5e-1").unwrap(), Value::num(-1.25));
        for bad in ["-", "1e", "--1", "1-2", "1.2.3", "+1", ".5", "0x10", "NaN", "Infinity", "-Infinity"] {
            assert!(parse(bad).is_err(), "{bad} parsed");
        }
        assert_eq!(Value::num(f64::NAN).to_json(), "null");
        assert_eq!(Value::num(f64::INFINITY).to_json(), "null");
        assert_eq!(Value::num(-0.0).to_json(), "0");
        assert_eq!(Value::num(1.5).to_json(), "1.5");
        assert_eq!(Value::num(1e16).to_json(), "10000000000000000");
    }

    #[test]
    fn a_number_an_f64_cannot_hold_is_written_back_as_it_was_read() {
        for text in [
            "9007199254740993", "-9007199254740993", "18446744073709551616", "123456789012345678901234567890",
            "0.1234567890123456789", "3.00000000000000000001", "1e400", "-1E+400", "1e-400", "1.23456789e-320", "1e99999999999999999999",
        ] {
            let value = parse(text).unwrap();
            assert_eq!(value.to_json(), text);
            assert_eq!(parse(&format!("{{\"a\": [{text}]}}")).unwrap().to_json(), format!("{{\"a\": [{text}]}}"));
            assert_eq!(value.as_f64(), text.parse().ok(), "still read as the nearest f64");
        }
        assert_ne!(parse("9007199254740993").unwrap(), parse("9007199254740992").unwrap());
        // Text that is no JSON number cannot be copied, and is refused rather than changed.
        for bad in ["09007199254740993", "9007199254740993.", "-.12345678901234567890"] {
            assert!(parse(bad).is_err(), "{bad} parsed");
        }
    }

    /// The truth a flag had when every number was read as an `f64`, written out as literals.
    #[test]
    fn a_number_is_as_true_as_its_f64_however_it_is_kept() {
        for (text, truth, written) in [
            // Kept as text, and nothing but zero to an `f64`.
            ("1e-400", false, "1e-400"),
            ("-1E-400", false, "-1E-400"),
            ("2e-324", false, "2e-324"),
            ("1e-99999999999999999999", false, "1e-99999999999999999999"),
            ("0e99999999999999999999", false, "0e99999999999999999999"),
            // Kept as text, and not zero.
            ("3e-324", true, "3e-324"),
            ("1.23456789e-320", true, "1.23456789e-320"),
            ("-9007199254740993", true, "-9007199254740993"),
            ("9007199254740993", true, "9007199254740993"),
            ("1e400", true, "1e400"),
            // Plain numbers.
            ("0", false, "0"),
            ("0.0", false, "0"),
            ("-0", false, "0"),
            ("-0.0", false, "0"),
            ("0e5", false, "0"),
            ("0E-5", false, "0"),
            ("1", true, "1"),
            ("-0.5", true, "-0.5"),
        ] {
            let value = parse(text).unwrap();
            assert_eq!(value.truthy(), truth, "{text}");
            assert_eq!(value.to_json(), written, "{text}");
        }
    }

    #[test]
    fn a_number_an_f64_holds_stays_a_plain_number() {
        for (text, number, written) in [
            ("1e3", 1000.0, "1000"), ("1.0", 1.0, "1"), ("0.1", 0.1, "0.1"), ("-0", 0.0, "0"), ("0.000", 0.0, "0"), ("2.50E-1", 0.25, "0.25"),
            ("9007199254740992", 9007199254740992.0, "9007199254740992"), ("1700000000.123456", 1700000000.123456, "1700000000.123456"),
        ] {
            assert_eq!(parse(text).unwrap(), Value::num(number), "{text}");
            assert_eq!(parse(text).unwrap().to_json(), written);
        }
    }

    #[test]
    fn whitespace_is_only_the_four_json_blanks_and_nesting_stops_at_sixty_four() {
        assert!(parse(" \t\r\n[ 1 , 2 ]\n").is_ok());
        for bad in ["\u{c}1", "\u{a0}1", "1\u{b}", "[1,\u{85}2]"] {
            assert!(parse(bad).is_err(), "{bad:?} parsed");
        }
        assert!(parse(&("[".repeat(64) + &"]".repeat(64))).is_ok());
        assert!(parse(&("[".repeat(65) + &"]".repeat(65))).is_err());
        assert!(parse(&format!("{}1{}", "{\"a\":".repeat(64), "}".repeat(64))).is_ok());
        assert!(parse(&format!("{}1{}", "{\"a\":".repeat(65), "}".repeat(65))).is_err());
        assert!(parse("[[],[],{}]").is_ok(), "siblings do not add up as depth");
        assert!(parse(&format!("[{}]", vec!["[]"; 200].join(","))).is_ok());
    }

    #[test]
    fn the_pretty_form_indents_and_round_trips() {
        let v = parse(r#"{"a": [1, {"b": []}], "c": {}}"#).unwrap();
        assert_eq!(v.to_json_pretty(), "{\n  \"a\": [\n    1,\n    {\n      \"b\": []\n    }\n  ],\n  \"c\": {}\n}\n");
        assert_eq!(parse(&v.to_json_pretty()).unwrap(), v);
    }
}
