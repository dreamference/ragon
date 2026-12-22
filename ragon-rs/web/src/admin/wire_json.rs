//! Reject repeated JSON members at every depth, including confirmation and nested inputs.
use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value};
use std::fmt;

pub(super) fn object(bytes: &[u8]) -> Result<Map<String, Value>, ()> {
    match serde_json::from_slice::<Unique>(bytes).map_err(|_| ())?.0 {
        Value::Object(fields) => Ok(fields),
        _ => Err(()),
    }
}

/// The key under which serde_json, built with `arbitrary_precision`, hands a number that is not a
/// 64-bit integer to a visitor. No request may use it as a member name.
const NUMBER_KEY: &str = "$serde_json::private::Number";

struct Unique(Value);
struct JsonVisitor;
/// The digits under [`NUMBER_KEY`]. serde_json passes them as an owned `String`, which it never does
/// for a string read from the input, so a member written by the client is refused.
struct NumberText(String);
struct NumberTextVisitor;

impl<'de> Deserialize<'de> for NumberText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_string(NumberTextVisitor)
    }
}

impl<'de> Visitor<'de> for NumberTextVisitor {
    type Value = NumberText;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number")
    }
    fn visit_string<E: Error>(self, s: String) -> Result<NumberText, E> {
        Ok(NumberText(s))
    }
}

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Unique;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value with unique object keys")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if key == NUMBER_KEY {
                let NumberText(text) = map.next_value()?;
                if !fields.is_empty() || map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(A::Error::custom("reserved member"));
                }
                // `1e400` is refused, as it is without the feature.
                return text
                    .parse::<Number>()
                    .ok()
                    .filter(|n| n.as_f64().is_some_and(f64::is_finite))
                    .map(|n| Unique(Value::Number(n)))
                    .ok_or_else(|| A::Error::custom("invalid number"));
            }
            let Unique(value) = map.next_value()?;
            if fields.insert(key, value).is_some() {
                return Err(A::Error::custom("duplicate member"));
            }
        }
        Ok(Unique(Value::Object(fields)))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
        let mut items = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Unique(Value::Array(items)))
    }
    fn visit_str<E: Error>(self, s: &str) -> Result<Unique, E> {
        Ok(Unique(Value::from(s)))
    }
    fn visit_bool<E: Error>(self, n: bool) -> Result<Unique, E> {
        Ok(Unique(Value::from(n)))
    }
    fn visit_u64<E: Error>(self, n: u64) -> Result<Unique, E> {
        Ok(Unique(Value::from(n)))
    }
    fn visit_i64<E: Error>(self, n: i64) -> Result<Unique, E> {
        Ok(Unique(Value::from(n)))
    }
    fn visit_f64<E: Error>(self, n: f64) -> Result<Unique, E> {
        Number::from_f64(n)
            .map(|n| Unique(Value::Number(n)))
            .ok_or_else(|| E::custom("invalid number"))
    }
    fn visit_unit<E: Error>(self) -> Result<Unique, E> {
        Ok(Unique(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::object;

    #[test]
    fn duplicate_member_is_refused_at_every_depth() {
        assert!(object(br#"{"a":1,"a":2}"#).is_err());
        assert!(object(br#"{"a":{"b":1,"b":1}}"#).is_err());
        assert!(object(br#"{"a":[{"b":1,"b":2}]}"#).is_err());
    }

    #[test]
    fn same_key_in_different_objects_is_fine() {
        let fields = object(br#"{"a":{"k":1},"b":{"k":2},"c":[{"k":3},{"k":4}]}"#).unwrap();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields["c"][1]["k"], 4);
    }

    #[test]
    fn only_a_top_level_object_is_accepted() {
        for bytes in [&b"[]"[..], b"1", b"\"x\"", b"null", b"true", b"", b"{", b"{} x"] {
            assert!(object(bytes).is_err(), "{:?}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn scalar_kinds_survive_the_round_trip() {
        let fields = object(br#"{"s":"x","t":true,"u":18446744073709551615,"i":-5,"f":1.5,"n":null}"#).unwrap();
        assert_eq!(fields["s"], "x");
        assert_eq!(fields["t"], true);
        assert_eq!(fields["u"], u64::MAX);
        assert_eq!(fields["i"], -5);
        assert_eq!(fields["f"], 1.5);
        assert!(fields["n"].is_null());
    }

    #[test]
    fn decimals_exponents_and_large_numbers_stay_numbers() {
        let fields = object(
            br#"{"f":-1.5,"e":2.5e3,"E":1E-2,"big":123456789012345678901234567890,"low":-9223372036854775809,"min":-9223372036854775808,"deep":[{"f":0.25}]}"#,
        )
        .unwrap();
        for (key, expected) in [("f", -1.5), ("e", 2500.0), ("E", 0.01), ("big", 1.2345678901234568e29), ("low", -9.223372036854776e18)] {
            assert!(fields[key].is_number(), "{key}: {}", fields[key]);
            assert_eq!(fields[key].as_f64(), Some(expected), "{key}");
        }
        assert_eq!(fields["min"], i64::MIN);
        assert_eq!(fields["deep"][0]["f"], 0.25);
        assert!(object(br#"{"f":1e400}"#).is_err());
    }

    #[test]
    fn a_client_cannot_spell_a_number_as_an_object() {
        for bytes in [
            &br#"{"a":{"$serde_json::private::Number":"abc"}}"#[..],
            br#"{"a":{"$serde_json::private::Number":"1.5"}}"#,
            br#"{"a":{"$serde_json::private::Number":"1\u002e5"}}"#,
            br#"{"a":{"\u0024serde_json::private::Number":"1.5"}}"#,
            br#"{"a":{"$serde_json::private::Number":1.5}}"#,
            br#"{"a":{"$serde_json::private::Number":"1.5","b":1}}"#,
            br#"{"a":{"b":1,"$serde_json::private::Number":"1.5"}}"#,
            br#"{"$serde_json::private::Number":"1.5"}"#,
        ] {
            assert!(object(bytes).is_err(), "{}", String::from_utf8_lossy(bytes));
        }
        // As a value it is only text.
        let fields = object(br#"{"a":"$serde_json::private::Number"}"#).unwrap();
        assert_eq!(fields["a"], "$serde_json::private::Number");
    }
}
