//! The value of one cell, as computed or as cached in the file.

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A cell value.
///
/// JSON form: `Number` is a JSON number, `Text` a string, `Bool` a boolean,
/// `Error` an object `{"error": "#DIV/0!"}` and `Empty` is `null`.
#[derive(Debug, Clone, PartialEq)]
pub enum CalcValue {
    Number(f64),
    Text(String),
    Bool(bool),
    /// An Excel error code such as `#DIV/0!`, `#N/A`, `#REF!`.
    Error(String),
    Empty,
}

/// Relative and absolute tolerance used when comparing numbers.
pub const NUMBER_TOLERANCE: f64 = 1e-9;

impl CalcValue {
    /// True when two values agree: numbers within relative 1e-9 or absolute
    /// 1e-9, text exactly, booleans exactly, errors by code.
    pub fn matches(&self, other: &CalcValue) -> bool {
        match (self, other) {
            (CalcValue::Number(a), CalcValue::Number(b)) => numbers_match(*a, *b),
            (CalcValue::Text(a), CalcValue::Text(b)) => a == b,
            (CalcValue::Bool(a), CalcValue::Bool(b)) => a == b,
            (CalcValue::Error(a), CalcValue::Error(b)) => a.eq_ignore_ascii_case(b),
            (CalcValue::Empty, CalcValue::Empty) => true,
            _ => false,
        }
    }

    /// Short type name used in messages.
    pub fn kind(&self) -> &'static str {
        match self {
            CalcValue::Number(_) => "number",
            CalcValue::Text(_) => "text",
            CalcValue::Bool(_) => "bool",
            CalcValue::Error(_) => "error",
            CalcValue::Empty => "empty",
        }
    }
}

fn numbers_match(a: f64, b: f64) -> bool {
    if a == b {
        return true;
    }
    if !a.is_finite() || !b.is_finite() {
        return false;
    }
    let diff = (a - b).abs();
    diff <= NUMBER_TOLERANCE || diff <= NUMBER_TOLERANCE * a.abs().max(b.abs())
}

impl fmt::Display for CalcValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CalcValue::Number(n) => write!(f, "{n}"),
            CalcValue::Text(s) => write!(f, "{s:?}"),
            CalcValue::Bool(b) => write!(f, "{}", if *b { "TRUE" } else { "FALSE" }),
            CalcValue::Error(e) => f.write_str(e),
            CalcValue::Empty => f.write_str("(empty)"),
        }
    }
}

impl Serialize for CalcValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            CalcValue::Number(n) => s.serialize_f64(*n),
            CalcValue::Text(t) => s.serialize_str(t),
            CalcValue::Bool(b) => s.serialize_bool(*b),
            CalcValue::Error(e) => {
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("error", e)?;
                m.end()
            }
            CalcValue::Empty => s.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for CalcValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(CalcValueVisitor)
    }
}

struct CalcValueVisitor;

impl<'de> Visitor<'de> for CalcValueVisitor {
    type Value = CalcValue;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(r##"a number, string, boolean, null, or {"error": "#CODE"}"##)
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<CalcValue, E> {
        Ok(CalcValue::Number(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<CalcValue, E> {
        Ok(CalcValue::Number(v as f64))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<CalcValue, E> {
        Ok(CalcValue::Number(v as f64))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<CalcValue, E> {
        Ok(CalcValue::Bool(v))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<CalcValue, E> {
        Ok(CalcValue::Text(v.to_string()))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<CalcValue, E> {
        Ok(CalcValue::Text(v))
    }
    fn visit_unit<E: de::Error>(self) -> Result<CalcValue, E> {
        Ok(CalcValue::Empty)
    }
    fn visit_none<E: de::Error>(self) -> Result<CalcValue, E> {
        Ok(CalcValue::Empty)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<CalcValue, D::Error> {
        CalcValue::deserialize(d)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<CalcValue, A::Error> {
        let mut code: Option<String> = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == "error" {
                if code.is_some() {
                    return Err(de::Error::duplicate_field("error"));
                }
                code = Some(map.next_value()?);
            } else {
                return Err(de::Error::unknown_field(&key, &["error"]));
            }
        }
        code.map(CalcValue::Error)
            .ok_or_else(|| de::Error::missing_field("error"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip() {
        let cases = [
            (CalcValue::Number(1.5), "1.5"),
            (CalcValue::Text("hi".into()), "\"hi\""),
            (CalcValue::Bool(true), "true"),
            (
                CalcValue::Error("#DIV/0!".into()),
                r##"{"error":"#DIV/0!"}"##,
            ),
            (CalcValue::Empty, "null"),
        ];
        for (v, json) in cases {
            assert_eq!(serde_json::to_string(&v).unwrap(), json);
            assert_eq!(serde_json::from_str::<CalcValue>(json).unwrap(), v);
        }
        assert_eq!(
            serde_json::from_str::<CalcValue>("3").unwrap(),
            CalcValue::Number(3.0)
        );
        assert!(serde_json::from_str::<CalcValue>(r#"{"err":"x"}"#).is_err());
    }

    #[test]
    fn tolerance() {
        let n = CalcValue::Number;
        assert!(n(1.0).matches(&n(1.0 + 1e-12)));
        assert!(n(1e12).matches(&n(1e12 + 1.0e2)));
        assert!(!n(1e12).matches(&n(1e12 + 1.0e4)));
        assert!(n(0.0).matches(&n(5e-10)));
        assert!(!n(0.0).matches(&n(1e-8)));
        assert!(!n(1.0).matches(&CalcValue::Text("1".into())));
        assert!(CalcValue::Error("#N/A".into()).matches(&CalcValue::Error("#n/a".into())));
    }
}
