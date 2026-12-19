//! Reject repeated JSON members at every depth, including confirmation and nested inputs.
use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value};
use std::fmt;

pub(super) fn object(bytes: &[u8]) -> Result<Map<String, Value>, ()> {
    match serde_json::from_slice::<Unique>(bytes).map_err(|_| ())?.0 {
        Value::Object(fields) => Ok(fields),
        _ => Err(()),
    }
}

struct Unique(Value);
struct JsonVisitor;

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
        while let Some((key, Unique(value))) = map.next_entry::<String, Unique>()? {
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
}
