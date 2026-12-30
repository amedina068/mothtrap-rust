//! Writes JSON text with the keys in the order of the first text.
//!
//! A `serde_json` object sorts its keys, except with the feature `preserve_order`. A library must not turn it on,
//! because Cargo then turns it on for the full app.

use std::collections::HashSet;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::Value;

/// The keys of JSON text, in their order.
enum Order {
    Leaf,
    List(Vec<Order>),
    Object(Vec<(String, Order)>),
}

/// The JSON text of `value`. `source` is the text that gave the value. A key with a new name takes the place of the
/// old one.
pub(super) fn to_string(source: &str, value: &Value) -> Option<String> {
    let order: Order = serde_json::from_str(source).ok()?;
    serde_json::to_string(&Ordered(&order, value)).ok()
}

impl<'de> Deserialize<'de> for Order {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(OrderVisitor)
    }
}

struct OrderVisitor;

impl<'de> Visitor<'de> for OrderVisitor {
    type Value = Order;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Order, E> {
        Ok(Order::Leaf)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Order, E> {
        Ok(Order::Leaf)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Order, E> {
        Ok(Order::Leaf)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Order, E> {
        Ok(Order::Leaf)
    }

    fn visit_str<E>(self, _: &str) -> Result<Order, E> {
        Ok(Order::Leaf)
    }

    fn visit_unit<E>(self) -> Result<Order, E> {
        Ok(Order::Leaf)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Order, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = list.next_element()? {
            items.push(item);
        }
        Ok(Order::List(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Order, A::Error> {
        let mut fields = Vec::new();
        while let Some(key) = map.next_key()? {
            fields.push((key, map.next_value()?));
        }
        Ok(Order::Object(fields))
    }
}

/// A value with the order of its keys.
struct Ordered<'a>(&'a Order, &'a Value);

impl Serialize for Ordered<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match (self.0, self.1) {
            (Order::List(order), Value::Array(items)) => {
                let last = std::iter::repeat(&Order::Leaf);
                serializer.collect_seq(
                    order
                        .iter()
                        .chain(last)
                        .zip(items)
                        .map(|(order, item)| Ordered(order, item)),
                )
            }
            (Order::Object(order), Value::Object(fields)) => {
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                let mut written = HashSet::with_capacity(fields.len());
                let known: HashSet<&str> = order.iter().map(|(key, _)| key.as_str()).collect();
                let mut renamed = fields.iter().filter(|(key, _)| !known.contains(key.as_str()));
                for (key, order) in order {
                    if !written.insert(key.as_str()) {
                        continue;
                    }
                    let entry = fields.get_key_value(key).or_else(|| renamed.next());
                    if let Some((key, value)) = entry {
                        map.serialize_entry(key, &Ordered(order, value))?;
                    }
                }
                for (key, value) in renamed {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
            (_, value) => value.serialize(serializer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_keys_keep_their_order() {
        let source = r#"{"z": 1, "a": {"y": [], "b": [{"d": 1.5, "c": null}]}, "z": 2, "m": "x"}"#;
        let mut value: Value = serde_json::from_str(source).unwrap();
        assert_eq!(
            to_string(source, &value).unwrap(),
            r#"{"z":2,"a":{"y":[],"b":[{"d":1.5,"c":null}]},"m":"x"}"#
        );
        value["a"]["b"] = json!("[Filtered]");
        value["m"] = json!({"new": true});
        value["last"] = json!(-1);
        assert_eq!(
            to_string(source, &value).unwrap(),
            r#"{"z":2,"a":{"y":[],"b":"[Filtered]"},"m":{"new":true},"last":-1}"#
        );
    }

    #[test]
    fn a_key_with_a_new_name_keeps_its_place() {
        let source = r#"{"z": 1, "4111": 2, "a": 3}"#;
        let value = json!({"z": 1, "[Filtered]": 2, "a": 3});
        assert_eq!(to_string(source, &value).unwrap(), r#"{"z":1,"[Filtered]":2,"a":3}"#);
    }
}
