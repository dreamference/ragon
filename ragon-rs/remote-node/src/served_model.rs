//! The model's name in a request the primary forwards (FRONTDOOR R67): the primary cannot know the
//! name this node serves its model under, so any other name is replaced. The rest of the request
//! stays as it came, byte for byte.

use std::ops::Range;

use ragon_supervisor::json::{self, Value};

const MODEL: &str = "model";

/// The request with a name the engine knows; None when it needs no change or is no JSON object.
pub(crate) fn renamed(body: &[u8], served: &[String]) -> Option<Vec<u8>> {
    let first = served.first()?;
    let text = std::str::from_utf8(body).ok()?;
    let found = fields(text, MODEL)?;
    let known = |at: &Range<usize>| matches!(json::parse(&text[at.clone()]), Ok(Value::String(name)) if served.contains(&name));
    if found.last().is_some_and(known) {
        return None;
    }
    let name = Value::str(first.as_str()).to_json();
    let Some(last) = found.last() else {
        // No model at all: the engine gets the one it serves.
        let open = text.find('{')? + 1;
        let comma = if text[open..].trim_start().starts_with('}') { "" } else { "," };
        return Some(format!("{}\"{MODEL}\":{name}{comma}{}", &text[..open], &text[open..]).into_bytes());
    };
    Some(format!("{}{name}{}", &text[..last.start], &text[last.end..]).into_bytes())
}

/// Where the values of the object's own fields named `key` are; None for what is no object.
fn fields(text: &str, key: &str) -> Option<Vec<Range<usize>>> {
    let bytes = text.as_bytes();
    let (mut at, mut depth, mut found) = (0, 0usize, Vec::new());
    // The start of the value that belongs to `key`, while it is being read.
    let mut value: Option<usize> = None;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                let end = string_end(bytes, at)?;
                let colon = end + bytes[end..].iter().position(|byte| !byte.is_ascii_whitespace())?;
                if depth == 1 && bytes[colon] == b':' {
                    let named = matches!(json::parse(&text[at..end]), Ok(Value::String(name)) if name == key);
                    value = named.then_some(colon + 1);
                    at = colon + 1;
                } else {
                    at = end;
                }
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' | b',' => {
                if depth == 1
                    && let Some(start) = value.take()
                {
                    let blank = text[start..at].len() - text[start..at].trim_start().len();
                    found.push(start + blank..start + text[start..at].trim_end().len());
                }
                depth = if bytes[at] == b',' { depth } else { depth.checked_sub(1)? };
            }
            byte if depth == 0 && !byte.is_ascii_whitespace() => return None,
            _ => {}
        }
        at += 1;
    }
    (depth == 0 && text.trim_start().starts_with('{')).then_some(found)
}

/// Behind the closing quote of the string that opens at `at`.
fn string_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut next = at + 1;
    while next < bytes.len() {
        match bytes[next] {
            b'"' => return Some(next + 1),
            b'\\' => next += 2,
            _ => next += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::renamed;

    fn change(body: &str) -> Option<String> {
        renamed(body.as_bytes(), &["org/m".to_string(), "org/m+a".to_string()]).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn an_unknown_name_is_replaced_and_nothing_else() {
        let body = |name: &str| format!(r#"{{"seed": 12345678901234567890, "input": [{{"model": "x", "t": "a\"}},{{"}}], "model" : {name}, "z": 1.50}}"#);
        assert_eq!(change(&body(r#""gpt-x""#)), Some(body(r#""org/m""#)));
        assert_eq!(change(&body("null")), Some(body(r#""org/m""#)));
    }

    #[test]
    fn a_served_name_stays() {
        for body in [r#"{"model":"org/m"}"#, r#"{"model":"org/m+a","x":{}}"#, r#"{"model":"x","model":"org/m"}"#, r#"{"mod\u0065l":"org/m"}"#] {
            assert_eq!(change(body), None, "{body}");
        }
    }

    #[test]
    fn a_request_without_a_name_gets_one() {
        assert_eq!(change("{}").as_deref(), Some(r#"{"model":"org/m"}"#));
        assert_eq!(change(r#" {"a":1}"#).as_deref(), Some(r#" {"model":"org/m","a":1}"#));
    }

    #[test]
    fn what_is_no_object_is_left_to_the_engine() {
        for body in ["", "[]", "1", "{", r#"{"model":"x"#, r#"{"model"}}"#, "x{}", "\"a\""] {
            assert_eq!(change(body), None, "{body}");
        }
        assert_eq!(renamed(b"{\"model\":\"x\"}", &[]), None, "no served model is known");
    }
}
