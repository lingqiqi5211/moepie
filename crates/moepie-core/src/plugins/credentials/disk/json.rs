use std::{borrow::Cow, collections::HashMap, fmt, str};

use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;

pub(super) struct Object<'a> {
    rows: Vec<Row<'a>>,
    positions: HashMap<Vec<u8>, usize>,
}

struct Row<'a> {
    name: &'a RawValue,
    key: Vec<u8>,
    value: &'a RawValue,
}

impl<'a> Object<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Option<Self> {
        serde_json::from_str(str::from_utf8(bytes).ok()?).ok()
    }

    pub(super) fn empty() -> Self {
        Self {
            rows: Vec::new(),
            positions: HashMap::new(),
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&'a RawValue> {
        self.positions
            .get(key.as_bytes())
            .map(|&i| self.rows[i].value)
    }

    pub(super) fn edited(
        &self,
        key: &str,
        body: Option<&RawValue>,
        remove: impl Fn(&[u8]) -> bool,
    ) -> Vec<u8> {
        let mut result = String::from("{");
        for row in &self.rows {
            if row.key == key.as_bytes() {
                if let Some(body) = body {
                    append(&mut result, row.name.get(), body);
                }
            } else if !remove(&row.key) {
                append(&mut result, row.name.get(), row.value);
            }
        }
        if self.get(key).is_none()
            && let Some(body) = body
        {
            let name = serde_json::to_string(key).expect("a string serializes to JSON");
            append(&mut result, &name, body);
        }
        if result.len() > 1 {
            result.push('\n');
        }
        result.push_str("}\n");
        result.into_bytes()
    }

    fn stringify_order(mut self) -> Vec<Row<'a>> {
        // ECMAScript enumerates array-index properties first, then other
        // properties in insertion order. u32::MAX itself is not an index.
        self.rows.sort_by_key(|row| array_index(&row.key));
        self.rows
    }
}

fn append(result: &mut String, name: &str, value: &RawValue) {
    if result.len() > 1 {
        result.push(',');
    }
    result.push_str("\n  ");
    result.push_str(name);
    result.push_str(": ");
    result.push_str(value.get());
}

fn array_index(key: &[u8]) -> u32 {
    str::from_utf8(key)
        .ok()
        .and_then(|key| key.parse::<u32>().ok().filter(|n| n.to_string() == key))
        .unwrap_or(u32::MAX)
}

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Map;
        impl<'de> de::Visitor<'de> for Map {
            type Value = Object<'de>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a JSON object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut object = Object::empty();
                while let Some((name, value)) = map.next_entry::<&RawValue, &RawValue>()? {
                    let key = decoded_string(name.get())
                        .ok_or_else(|| de::Error::custom("invalid JSON key"))?;
                    if let Some(&i) = object.positions.get(key.as_ref()) {
                        // JSON.parse keeps the first position and last value.
                        object.rows[i].value = value;
                    } else {
                        object.positions.insert(key.to_vec(), object.rows.len());
                        object.rows.push(Row {
                            name,
                            key: key.into_owned(),
                            value,
                        });
                    }
                }
                Ok(object)
            }
        }
        deserializer.deserialize_map(Map)
    }
}

// serde_json's byte-string decoding represents lone UTF-16 surrogates as
// WTF-8. JSON.parse accepts them, including in names of unknown properties.
fn decoded_string(text: &str) -> Option<Cow<'_, [u8]>> {
    struct Bytes;
    impl<'de> de::Visitor<'de> for Bytes {
        type Value = Cow<'de, [u8]>;

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("a JSON string")
        }

        fn visit_borrowed_bytes<E: de::Error>(self, value: &'de [u8]) -> Result<Self::Value, E> {
            Ok(Cow::Borrowed(value))
        }

        fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
            Ok(Cow::Owned(value.to_vec()))
        }
    }
    serde_json::Deserializer::from_str(text)
        .deserialize_bytes(Bytes)
        .ok()
}

pub(super) fn raw(text: &str) -> Option<&RawValue> {
    serde_json::from_str(text).ok()
}

pub(super) fn same_slot(left: Option<&RawValue>, right: Option<&RawValue>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => equivalent(left.get(), right.get(), 0),
        _ => false,
    }
}

// Compare the values that JSON.stringify sees without reserializing Rust
// floats or sorting arbitrary property names. Raw values keep disk writes
// independent of that comparison and preserve bytes of unrelated rows.
fn equivalent(left: &str, right: &str, depth: usize) -> bool {
    if left == right {
        return true;
    }
    if depth >= 128 {
        return false;
    }
    match (left.as_bytes()[0], right.as_bytes()[0]) {
        (b'{', b'{') => {
            let (Some(left), Some(right)) = (
                Object::parse(left.as_bytes()),
                Object::parse(right.as_bytes()),
            ) else {
                return false;
            };
            let left = left.stringify_order();
            let right = right.stringify_order();
            left.len() == right.len()
                && left.iter().zip(&right).all(|(a, b)| {
                    a.key == b.key && equivalent(a.value.get(), b.value.get(), depth + 1)
                })
        }
        (b'[', b'[') => {
            let (Ok(left), Ok(right)) = (
                serde_json::from_str::<Vec<&RawValue>>(left),
                serde_json::from_str::<Vec<&RawValue>>(right),
            ) else {
                return false;
            };
            left.len() == right.len()
                && left
                    .iter()
                    .zip(&right)
                    .all(|(a, b)| equivalent(a.get(), b.get(), depth + 1))
        }
        (b'"', b'"') => decoded_string(left)
            .zip(decoded_string(right))
            .is_some_and(|(a, b)| a == b),
        _ => {
            matches!((numeric_or_null(left), numeric_or_null(right)), (Some(a), Some(b)) if a == b)
        }
    }
}

fn numeric_or_null(text: &str) -> Option<Option<f64>> {
    if text == "null" {
        return Some(None);
    }
    // The checked lexeme is a JSON number. JS parses through binary64 and
    // JSON.stringify emits null for overflow to either infinity.
    let value = text.parse::<f64>().ok()?;
    Some(value.is_finite().then_some(value))
}
