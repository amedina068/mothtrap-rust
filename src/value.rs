//! Turns a value of the app into a JSON value with a budget.
//!
//! The serializer stops at a depth, at a number of characters for each text, at 100 keys for each object and at
//! a total number of values (`PROTOCOL.md`, section 9). It never builds more than the budget, so a very large
//! object costs little memory.
//!
//! A text keeps [`MARGIN`] characters after its limit. The scrubber reads them, and then it cuts the text. A cut
//! inside `https://user:password@host` hides the password from the rules, because they look for the `@`.

use std::fmt::{self, Display, Write as _};

use serde::ser::{self, Serialize};
use serde_json::{Map, Number, Value};

use crate::busy::guarded;

/// The levels of `extra`, of a query and of a body.
pub(crate) const DEPTH: usize = 5;
/// The levels of a context, and of one value of `extra`.
pub(crate) const FIELD_DEPTH: usize = DEPTH - 1;
/// The levels of one value of a breadcrumb or of the user.
pub(crate) const SHORT_DEPTH: usize = 2;
/// The characters of one text.
pub(crate) const STRING: usize = 1024;
/// The characters of one key.
pub(crate) const KEY: usize = 200;
/// The characters that a text keeps after its limit, for the scrubber.
pub(crate) const MARGIN: usize = 1024;
/// The keys of one object, and the items of one list.
pub(crate) const KEYS: usize = 100;
/// The values of one call.
const NODES: usize = 2500;

/// The text in place of a value that is over the budget.
pub(crate) const TRUNCATED: &str = "[Truncated]";
/// The text in place of a value whose `Serialize` failed.
const UNREADABLE: &str = "[Unreadable]";
/// The key that tells how many keys an object lost.
pub(crate) const MORE: &str = "...";

/// The JSON value of a value of the app, with at most `depth` levels of lists and objects.
pub(crate) fn serialize<T: Serialize + ?Sized>(value: &T, depth: usize) -> Value {
    guarded(|| {
        let mut state = State::new(NODES);
        let budget = Budget {
            state: &mut state,
            depth,
        };
        budget.read(value)
    })
    .unwrap_or_else(|| UNREADABLE.into())
}

/// An object with the budget. A value that is not an object becomes the field `value`.
pub(crate) fn serialize_object<T: Serialize + ?Sized>(value: &T, depth: usize) -> Map<String, Value> {
    match serialize(value, depth) {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        other => Map::from_iter([("value".to_owned(), other)]),
    }
}

/// The text of a value with at most `limit` characters and the margin. `None` for an empty text.
pub(crate) fn display(value: &(impl Display + ?Sized), limit: usize) -> Option<String> {
    let mut writer = Bounded::new(limit + MARGIN);
    guarded(|| {
        // An error tells that the text is over the limit.
        let _ = write!(writer, "{value}");
    });
    Some(writer.text).filter(|text| !text.is_empty())
}

/// The first `limit` characters of a text and the margin.
pub(crate) fn bounded(text: &str, limit: usize) -> &str {
    text.char_indices()
        .nth(limit + MARGIN)
        .map_or(text, |(end, _)| text.get(..end).unwrap_or(text))
}

/// Cuts a text to a number of characters, with `...` at the end.
pub(crate) fn cut(mut text: String, limit: usize) -> String {
    if text.len() <= limit || text.char_indices().nth(limit).is_none() {
        return text;
    }
    let end = text
        .char_indices()
        .nth(limit.saturating_sub(3))
        .map_or(0, |(end, _)| end);
    text.truncate(end);
    text.push_str("...");
    text
}

/// Applies the limits to a JSON value that the app made with no serializer of the SDK.
///
/// With `margin`, a text keeps the margin for the scrubber, and a key does not change. The scrubber looks at the full
/// key.
pub(crate) fn limit(value: &mut Value, depth: usize, margin: usize) {
    // The notes of a first pass are values too.
    limit_value(value, depth, margin, &mut (2 * NODES));
}

/// [`limit`] for the fields of an event.
pub(crate) fn limit_object(fields: &mut Map<String, Value>, depth: usize, margin: usize) {
    if fields.is_empty() {
        return;
    }
    let mut value = Value::Object(std::mem::take(fields));
    limit(&mut value, depth, margin);
    if let Value::Object(limited) = value {
        *fields = limited;
    }
}

fn limit_value(value: &mut Value, depth: usize, margin: usize, left: &mut usize) {
    if *left == 0 || (depth == 0 && matches!(value, Value::Array(_) | Value::Object(_))) {
        *value = TRUNCATED.into();
        return;
    }
    *left -= 1;
    match value {
        Value::String(text) => shorten(text, STRING, margin),
        Value::Array(items) => {
            // The list of a first pass has 100 items and a note.
            if items.len() > KEYS + 1 {
                let more = items.drain(KEYS..).count();
                items.push(format!("[{more} more items]").into());
            }
            for item in items {
                limit_value(item, depth - 1, margin, left);
            }
        }
        Value::Object(fields) => {
            let has_long_key = margin == 0 && fields.keys().any(|key| key.chars().nth(KEY).is_some());
            let more = fields.len().checked_sub(KEYS).filter(|more| *more > 1);
            if has_long_key || more.is_some() {
                let count = if more.is_some() { KEYS } else { fields.len() };
                let old = std::mem::take(fields).into_iter().take(count);
                *fields = if margin == 0 {
                    old.map(|(key, value)| (cut(key, KEY), value)).collect()
                } else {
                    old.collect()
                };
            }
            if let Some(more) = more {
                fields.insert(MORE.to_owned(), format!("[{more} more keys]").into());
            }
            for item in fields.values_mut() {
                limit_value(item, depth - 1, margin, left);
            }
        }
        _ => {}
    }
}

/// Cuts a text to its limit. With a margin, the text keeps the margin and gets no `...`.
pub(crate) fn shorten(text: &mut String, limit: usize, margin: usize) {
    if margin == 0 {
        *text = cut(std::mem::take(text), limit);
    } else {
        let length = bounded(text, limit).len();
        if length < text.len() {
            *text = bounded(text, limit).to_owned();
        }
    }
}

/// A writer that stops after a number of characters, so the full text is never in memory.
pub(crate) struct Bounded {
    pub(crate) text: String,
    left: usize,
}

impl Bounded {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            left: limit,
        }
    }
}

impl fmt::Write for Bounded {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            if self.left == 0 {
                return Err(fmt::Error);
            }
            self.left -= 1;
            self.text.push(character);
        }
        Ok(())
    }
}

/// The error of a `Serialize` of the app. The text of the error can have private data, so it goes nowhere.
#[derive(Debug)]
struct Unreadable;

impl Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the SDK cannot read the value")
    }
}

impl std::error::Error for Unreadable {}

impl ser::Error for Unreadable {
    fn custom<T: Display>(_: T) -> Self {
        Self
    }
}

/// The part of the budget that all the levels share.
struct State {
    /// The values that are left.
    left: usize,
    /// The start of a list or of an object that is too long. An error stops the `Serialize` of the app, so a list
    /// with no end costs no time.
    start: Option<Value>,
}

impl State {
    fn new(left: usize) -> Self {
        Self { left, start: None }
    }

    /// Keeps the start of the value, and gives the error that stops the app.
    fn stop(&mut self, start: Value) -> Unreadable {
        self.start = Some(start);
        Unreadable
    }
}

/// The values and the levels that are left.
struct Budget<'a> {
    state: &'a mut State,
    depth: usize,
}

impl Budget<'_> {
    /// A value that fails becomes a note, and the values around it stay.
    fn read<T: Serialize + ?Sized>(self, value: &T) -> Value {
        let Self { state, depth } = self;
        if state.left == 0 {
            return TRUNCATED.into();
        }
        state.left -= 1;
        let budget = Budget {
            state: &mut *state,
            depth,
        };
        let result = value.serialize(budget);
        let start = state.start.take();
        result.unwrap_or_else(|_| start.unwrap_or_else(|| UNREADABLE.into()))
    }
}

fn text(value: &str) -> Value {
    bounded(value, STRING).into()
}

fn float(value: f64) -> Value {
    Number::from_f64(value).map_or_else(
        || {
            let name = match value {
                _ if value.is_nan() => "NaN",
                _ if value > 0.0 => "Infinity",
                _ => "-Infinity",
            };
            name.into()
        },
        Value::Number,
    )
}

/// `{"Variant": value}` for a variant of an enum.
fn wrap(variant: Option<&'static str>, value: Value) -> Value {
    match variant {
        Some(name) => Value::Object(Map::from_iter([(name.to_owned(), value)])),
        None => value,
    }
}

/// The note about the items or the keys that are not here. The number is not always known.
fn note(more: Option<usize>, name: &str) -> Value {
    more.map_or_else(|| format!("[more {name}]"), |more| format!("[{more} more {name}]"))
        .into()
}

/// A list. `depth` is `None` when the list is too deep.
struct ListWriter<'a> {
    state: &'a mut State,
    depth: Option<usize>,
    items: Vec<Value>,
    /// The length that the app gave.
    length: Option<usize>,
    variant: Option<&'static str>,
}

impl ListWriter<'_> {
    fn add<T: Serialize + ?Sized>(&mut self, value: &T) -> Read<()> {
        let Some(depth) = self.depth else {
            let start = self.finish();
            return Err(self.state.stop(start));
        };
        if self.items.len() >= KEYS || self.state.left == 0 {
            let more = self.length.map(|length| length.saturating_sub(self.items.len()));
            self.items.push(note(more, "items"));
            let start = self.finish();
            return Err(self.state.stop(start));
        }
        let state = &mut *self.state;
        self.items.push(Budget { state, depth }.read(value));
        Ok(())
    }

    fn finish(&mut self) -> Value {
        let value = match self.depth {
            Some(_) => std::mem::take(&mut self.items).into(),
            None => TRUNCATED.into(),
        };
        wrap(self.variant, value)
    }
}

/// An object. `depth` is `None` when the object is too deep.
struct MapWriter<'a> {
    state: &'a mut State,
    depth: Option<usize>,
    fields: Map<String, Value>,
    /// The length that the app gave.
    length: Option<usize>,
    /// The keys that the SDK read, and the ones that have no name.
    read: usize,
    unnamed: usize,
    key: Option<String>,
    variant: Option<&'static str>,
}

impl MapWriter<'_> {
    /// Makes sure that the object has space for one more key.
    fn next(&mut self) -> Read<usize> {
        if let Some(depth) = self.depth
            && self.read < KEYS
            && self.state.left > 0
        {
            self.read += 1;
            return Ok(depth);
        }
        let more = self.length.map(|length| length.saturating_sub(self.fields.len()));
        self.unnamed = 0;
        self.fields.insert(MORE.to_owned(), note(more, "keys"));
        let start = self.finish();
        Err(self.state.stop(start))
    }

    fn add<T: Serialize + ?Sized>(&mut self, key: String, value: &T) -> Read<()> {
        let depth = self.next()?;
        self.insert(key, value, depth);
        Ok(())
    }

    fn insert<T: Serialize + ?Sized>(&mut self, key: String, value: &T, depth: usize) {
        let state = &mut *self.state;
        self.fields.insert(key, Budget { state, depth }.read(value));
    }

    fn finish(&mut self) -> Value {
        let mut fields = std::mem::take(&mut self.fields);
        if self.unnamed > 0 {
            fields.insert(MORE.to_owned(), note(Some(self.unnamed), "keys"));
        }
        let value = match self.depth {
            Some(_) => Value::Object(fields),
            None => TRUNCATED.into(),
        };
        wrap(self.variant, value)
    }
}

impl<'a> Budget<'a> {
    fn list(self, length: Option<usize>, variant: Option<&'static str>) -> ListWriter<'a> {
        ListWriter {
            depth: self.depth.checked_sub(1),
            state: self.state,
            items: Vec::new(),
            length,
            variant,
        }
    }

    fn map(self, length: Option<usize>, variant: Option<&'static str>) -> MapWriter<'a> {
        MapWriter {
            depth: self.depth.checked_sub(1),
            state: self.state,
            fields: Map::new(),
            length,
            read: 0,
            unnamed: 0,
            key: None,
            variant,
        }
    }
}

type Read<T = Value> = Result<T, Unreadable>;

impl<'a> ser::Serializer for Budget<'a> {
    type Ok = Value;
    type Error = Unreadable;
    type SerializeSeq = ListWriter<'a>;
    type SerializeTuple = ListWriter<'a>;
    type SerializeTupleStruct = ListWriter<'a>;
    type SerializeTupleVariant = ListWriter<'a>;
    type SerializeMap = MapWriter<'a>;
    type SerializeStruct = MapWriter<'a>;
    type SerializeStructVariant = MapWriter<'a>;

    fn serialize_bool(self, value: bool) -> Read {
        Ok(value.into())
    }

    fn serialize_i8(self, value: i8) -> Read {
        Ok(value.into())
    }

    fn serialize_i16(self, value: i16) -> Read {
        Ok(value.into())
    }

    fn serialize_i32(self, value: i32) -> Read {
        Ok(value.into())
    }

    fn serialize_i64(self, value: i64) -> Read {
        Ok(value.into())
    }

    fn serialize_i128(self, value: i128) -> Read {
        // The server reads 64-bit numbers.
        Ok(i64::try_from(value).map_or_else(|_| value.to_string().into(), Value::from))
    }

    fn serialize_u8(self, value: u8) -> Read {
        Ok(value.into())
    }

    fn serialize_u16(self, value: u16) -> Read {
        Ok(value.into())
    }

    fn serialize_u32(self, value: u32) -> Read {
        Ok(value.into())
    }

    fn serialize_u64(self, value: u64) -> Read {
        self.serialize_i128(value.into())
    }

    fn serialize_u128(self, value: u128) -> Read {
        Ok(i64::try_from(value).map_or_else(|_| value.to_string().into(), Value::from))
    }

    fn serialize_f32(self, value: f32) -> Read {
        // `0.1_f32` is 0.10000000149011612 as an `f64`. Its text is the number that the app wrote.
        Ok(float(value.to_string().parse().unwrap_or_else(|_| value.into())))
    }

    fn serialize_f64(self, value: f64) -> Read {
        Ok(float(value))
    }

    fn serialize_char(self, value: char) -> Read {
        Ok(value.to_string().into())
    }

    fn serialize_str(self, value: &str) -> Read {
        Ok(text(value))
    }

    fn serialize_bytes(self, value: &[u8]) -> Read {
        Ok(std::str::from_utf8(value).map_or_else(|_| format!("[{} bytes]", value.len()).into(), text))
    }

    fn serialize_none(self) -> Read {
        Ok(Value::Null)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Read {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Read {
        Ok(Value::Null)
    }

    fn serialize_unit_struct(self, _: &'static str) -> Read {
        Ok(Value::Null)
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Read {
        Ok(text(variant))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> Read {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Read {
        let mut map = self.map(Some(1), None);
        map.add(variant.to_owned(), value)?;
        Ok(map.finish())
    }

    fn serialize_seq(self, length: Option<usize>) -> Read<ListWriter<'a>> {
        Ok(self.list(length, None))
    }

    fn serialize_tuple(self, length: usize) -> Read<ListWriter<'a>> {
        Ok(self.list(Some(length), None))
    }

    fn serialize_tuple_struct(self, _: &'static str, length: usize) -> Read<ListWriter<'a>> {
        Ok(self.list(Some(length), None))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        length: usize,
    ) -> Read<ListWriter<'a>> {
        Ok(self.list(Some(length), Some(variant)))
    }

    fn serialize_map(self, length: Option<usize>) -> Read<MapWriter<'a>> {
        Ok(self.map(length, None))
    }

    fn serialize_struct(self, _: &'static str, length: usize) -> Read<MapWriter<'a>> {
        Ok(self.map(Some(length), None))
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        length: usize,
    ) -> Read<MapWriter<'a>> {
        Ok(self.map(Some(length), Some(variant)))
    }

    fn collect_str<T: Display + ?Sized>(self, value: &T) -> Read {
        let mut writer = Bounded::new(STRING + MARGIN);
        // An error tells that the text is over the limit.
        let _ = write!(writer, "{value}");
        Ok(writer.text.into())
    }
}

impl ser::SerializeSeq for ListWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Read<()> {
        self.add(value)
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

impl ser::SerializeTuple for ListWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Read<()> {
        self.add(value)
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

impl ser::SerializeTupleStruct for ListWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Read<()> {
        self.add(value)
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

impl ser::SerializeTupleVariant for ListWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Read<()> {
        self.add(value)
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

impl ser::SerializeMap for MapWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Read<()> {
        self.next()?;
        self.key = read_key(key);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Read<()> {
        match (self.key.take(), self.depth) {
            (Some(key), Some(depth)) => self.insert(key, value, depth),
            // The scrubber filters a value by the name of its key. So a value whose key has no name stays here.
            _ => self.unnamed += 1,
        }
        Ok(())
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

impl ser::SerializeStruct for MapWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Read<()> {
        self.add(bounded(key, KEY).to_owned(), value)
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

impl ser::SerializeStructVariant for MapWriter<'_> {
    type Ok = Value;
    type Error = Unreadable;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Read<()> {
        self.add(bounded(key, KEY).to_owned(), value)
    }

    fn end(mut self) -> Read {
        Ok(self.finish())
    }
}

/// The name of a key: a text, a number, a bool or a variant with no data.
fn read_key<T: Serialize + ?Sized>(key: &T) -> Option<String> {
    let mut state = State::new(0);
    let budget = Budget {
        state: &mut state,
        depth: 0,
    };
    match key.serialize(budget).ok()? {
        Value::String(text) if text != TRUNCATED => Some(bounded(&text, KEY).to_owned()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;

    use serde::Serializer;
    use serde_json::json;

    use super::*;

    #[derive(serde::Serialize)]
    enum Shape {
        Dot,
        Line(u8),
        Box(u8, u8),
        Circle { radius: f32 },
    }

    #[derive(serde::Serialize)]
    struct Order {
        id: u64,
        shapes: Vec<Shape>,
        note: Option<&'static str>,
        missing: Option<u8>,
        unit: (),
        letter: char,
    }

    #[test]
    fn a_struct_keeps_its_values() {
        let order = Order {
            id: 7,
            shapes: vec![
                Shape::Dot,
                Shape::Line(1),
                Shape::Box(1, 2),
                Shape::Circle { radius: 0.1 },
            ],
            note: Some("a"),
            missing: None,
            unit: (),
            letter: 'x',
        };
        assert_eq!(
            serialize(&order, DEPTH),
            json!({
                "id": 7,
                "shapes": ["Dot", {"Line": 1}, {"Box": [1, 2]}, {"Circle": {"radius": 0.1}}],
                "note": "a",
                "missing": null,
                "unit": null,
                "letter": "x",
            })
        );
    }

    #[test]
    fn a_number_that_the_server_cannot_read_becomes_a_text() {
        assert_eq!(serialize(&u64::MAX, 1), json!("18446744073709551615"));
        assert_eq!(serialize(&i128::MIN, 1), json!(i128::MIN.to_string()));
        assert_eq!(serialize(&5_u128, 1), json!(5));
        assert_eq!(serialize(&f64::NAN, 1), json!("NaN"));
        assert_eq!(serialize(&f64::INFINITY, 1), json!("Infinity"));
        assert_eq!(serialize(&f32::NEG_INFINITY, 1), json!("-Infinity"));
    }

    #[test]
    fn the_depth_has_a_limit() {
        let deep = (0..20).fold(json!("leaf"), |value, _| json!({ "a": value }));
        assert_eq!(
            serialize(&deep, DEPTH),
            json!({"a": {"a": {"a": {"a": {"a": "[Truncated]"}}}}})
        );
        assert_eq!(serialize(&json!([1]), 0), json!("[Truncated]"));
        assert_eq!(serialize(&Shape::Line(1), 0), json!("[Truncated]"));
    }

    #[test]
    fn a_list_and_an_object_have_100_items_and_a_note() {
        let list = serialize(&(0..250).collect::<Vec<_>>(), DEPTH);
        assert_eq!(list.as_array().unwrap().len(), KEYS + 1);
        assert_eq!(list[KEYS], "[150 more items]");

        let keys: BTreeMap<String, u8> = (0..101).map(|index| (format!("{index:03}"), 0)).collect();
        let object = serialize(&keys, DEPTH);
        assert_eq!(object.as_object().unwrap().len(), KEYS + 1);
        assert_eq!(object[MORE], "[1 more keys]");
    }

    /// A list or an object with no end. The number tells how many items the SDK took.
    struct NoEnd<'a>(bool, &'a Cell<usize>);

    impl Serialize for NoEnd<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let items = (0..).inspect(|_| self.1.set(self.1.get() + 1));
            if self.0 {
                serializer.collect_map(items.map(|item: u64| (item, item)))
            } else {
                serializer.collect_seq(items)
            }
        }
    }

    #[test]
    fn a_value_with_no_end_stops_at_the_limit() {
        let read = Cell::new(0);
        let value = serialize(
            &BTreeMap::from([("a", NoEnd(false, &read)), ("b", NoEnd(true, &read))]),
            DEPTH,
        );
        assert_eq!(value["a"].as_array().unwrap().len(), KEYS + 1);
        assert_eq!(value["a"][KEYS], "[more items]");
        assert_eq!(value["b"].as_object().unwrap().len(), KEYS + 1);
        assert_eq!(
            (&value["b"]["99"], &value["b"][MORE]),
            (&json!(99), &json!("[more keys]"))
        );
        assert_eq!(serialize(&NoEnd(false, &read), 0), json!("[Truncated]"));
        assert_eq!(serialize(&NoEnd(true, &read), 0), json!("[Truncated]"));
        assert!(read.get() < 3 * KEYS, "{}", read.get());
    }

    #[test]
    fn all_the_values_have_one_limit() {
        fn count(value: &Value) -> usize {
            1 + match value {
                Value::Array(items) => items.iter().map(count).sum(),
                Value::Object(fields) => fields.values().map(count).sum(),
                _ => 0,
            }
        }
        let wide = vec![vec![vec![1; 100]; 100]; 100];
        assert!(count(&serialize(&wide, DEPTH)) < NODES + 300);
    }

    #[test]
    fn a_long_text_keeps_the_margin_for_the_scrubber() {
        let value = serialize(&"é".repeat(5000), DEPTH);
        assert_eq!(value.as_str().unwrap().chars().count(), STRING + MARGIN);
        assert_eq!(cut("é".repeat(5000), 10), format!("{}...", "é".repeat(7)));
        assert_eq!(cut("é".repeat(10), 10), "é".repeat(10));
    }

    /// Writes for ever, or until the writer stops it.
    struct Endless<'a>(&'a Cell<usize>);

    impl Display for Endless<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            loop {
                self.0.set(self.0.get() + 1);
                f.write_str("0123456789")?;
            }
        }
    }

    impl Serialize for Endless<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_str(self)
        }
    }

    #[test]
    fn a_display_stops_at_the_limit() {
        let calls = Cell::new(0);
        assert_eq!(display(&Endless(&calls), 100).unwrap().len(), 100 + MARGIN);
        assert!(calls.get() < 200);
        let text = serialize(&Endless(&calls), DEPTH);
        assert_eq!(text.as_str().unwrap().len(), STRING + MARGIN);
    }

    struct Fails;

    impl Serialize for Fails {
        fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(ser::Error::custom("password=hunter2"))
        }
    }

    struct Panics;

    impl Serialize for Panics {
        fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            panic!("a test panic")
        }
    }

    impl Display for Panics {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("start")?;
            panic!("a test panic")
        }
    }

    #[test]
    fn a_value_that_fails_does_not_remove_the_others() {
        #[derive(serde::Serialize)]
        struct Mixed {
            good: u8,
            bad: Fails,
        }
        let value = serialize(&Mixed { good: 1, bad: Fails }, DEPTH);
        assert_eq!(value, json!({"good": 1, "bad": "[Unreadable]"}));
    }

    #[test]
    fn the_limits_of_a_json_value_do_not_change_it_two_times() {
        let list: Vec<usize> = (0..250).collect();
        let fields: Map<String, Value> = (0..250).map(|key| (format!("{key:03}"), json!(1))).collect();
        let raw = json!({
            "list": list, "fields": fields, "text": "a".repeat(5000), "k".repeat(300): 1, "deep": [[[[1]]]],
        });
        let mut value = raw.clone();
        limit(&mut value, 3, MARGIN);
        assert_eq!(value["text"].as_str().unwrap().len(), STRING + MARGIN);
        assert!(value.get("k".repeat(300)).is_some());
        limit(&mut value, 3, 0);
        assert_eq!(value["list"].as_array().unwrap().len(), KEYS + 1);
        assert_eq!(value["list"][KEYS], "[150 more items]");
        assert_eq!(value["fields"].as_object().unwrap().len(), KEYS + 1);
        assert_eq!(value["fields"][MORE], "[150 more keys]");
        assert_eq!(value["text"].as_str().unwrap().len(), STRING);
        assert_eq!(value["deep"], json!([["[Truncated]"]]));
        assert!(value.as_object().unwrap().keys().all(|key| key.len() <= KEY));
        let before = value.clone();
        limit(&mut value, 3, 0);
        assert_eq!(value, before);
        // The serializer gives the same result.
        let mut serialized = serialize(&raw, 3);
        limit(&mut serialized, 3, 0);
        assert_eq!(serialized, before);
    }

    #[test]
    fn a_panic_in_the_code_of_the_app_goes_nowhere() {
        assert_eq!(serialize(&Panics, DEPTH), json!("[Unreadable]"));
        assert_eq!(display(&Panics, 10).as_deref(), Some("start"));
    }

    #[test]
    fn a_key_that_is_not_a_text_gets_its_text() {
        let numbers = BTreeMap::from([(1, "a"), (2, "b")]);
        assert_eq!(serialize(&numbers, DEPTH), json!({"1": "a", "2": "b"}));
        let lists = BTreeMap::from([(vec![1], "hunter2")]);
        assert_eq!(serialize(&lists, DEPTH), json!({"...": "[1 more keys]"}));
    }

    #[test]
    fn a_value_that_is_not_an_object_becomes_one() {
        assert_eq!(Value::Object(serialize_object(&json!({"a": 1}), 1)), json!({"a": 1}));
        assert_eq!(Value::Object(serialize_object(&1, 1)), json!({"value": 1}));
        assert!(serialize_object(&(), 1).is_empty());
    }
}
