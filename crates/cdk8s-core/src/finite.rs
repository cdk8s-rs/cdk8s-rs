//! Finds the numbers that JSON cannot hold. Shared with `cdk8s-helm`; not
//! part of the public API.
//!
//! It is a contract with the published versions of `cdk8s-helm`: 0.x.y must
//! work with `cdk8s-core` 0.x.z, for every z ≥ y. So a patch release does not
//! rename, remove or deprecate [`non_finite_paths`], nor change its
//! signature; a new minor version can. `tests/compatibility.rs` holds the
//! signature. The whole contract is "Versions and compatibility" in
//! `docs/ARCHITECTURE.md`.
//!
//! serde_json writes NaN and the infinities as `null`, without an error. In
//! a manifest that `null` can remove a limit or bring a default back, and in
//! the values of a Helm chart it removes the chart's own value. Once the
//! value is a `serde_json::Value`, that `null` looks like any other, so the
//! search runs before, on the value the user gave.
//!
//! The search is a [`Serializer`] that writes nothing. It follows a value as
//! `serde_json::to_value` does (the same data model, human-readable, the same
//! keys), so it sees every number that serde_json is given as a number. It
//! does not see one that the value's own `Serialize` has already turned into
//! something else, such as a `serde_json::Value`.

use std::fmt;

use serde::ser::{self, Serialize, Serializer};

use crate::paths::{display, push_key};

/// The JSON path of each NaN or infinite number of `value`, in the order they
/// are serialized: `spec.limits[0].ratio`, or `(document root)` for `value`
/// itself. A path shows the keys of maps, escaped, and never a value.
///
/// Empty when there is none. If a type's own `Serialize` fails, the search
/// stops there and returns what it found: serializing the value for good
/// reports that failure.
///
/// A key of a map is not searched: serde_json refuses one that is not finite.
/// When one key is serialized twice, which `#[serde(flatten)]` allows, a
/// number is reported even if the other occurrence would replace it.
pub fn non_finite_paths<T: Serialize + ?Sized>(value: &T) -> Vec<String> {
    let mut found = Found::new();
    // The only error is the type's own: see above.
    let _ = value.serialize(Finder(&mut found));
    found.iter().map(|segments| show(segments)).collect()
}

/// The paths found so far, each from its innermost segment: a segment is
/// added to them on the way up, so a value without such numbers costs almost
/// no allocation (only the keys given apart from their value).
type Found = Vec<Vec<Segment>>;

#[derive(Clone)]
enum Segment {
    /// A field or a variant.
    Name(&'static str),
    /// A key of a map, as serde_json writes it.
    Key(String),
    Index(usize),
    /// A key serde_json refuses: serializing the value fails.
    Refused,
}

fn show(segments: &[Segment]) -> String {
    let mut path = String::new();
    for segment in segments.iter().rev() {
        match segment {
            Segment::Name(name) => push_key(&mut path, name),
            Segment::Key(key) => push_key(&mut path, key),
            Segment::Index(index) => path.push_str(&format!("[{index}]")),
            Segment::Refused => path.push_str("[…]"),
        }
    }
    display(&path).to_owned()
}

/// Searches `value`, and puts `segment` before the paths found in it.
fn search<T: Serialize + ?Sized>(
    found: &mut Found,
    value: &T,
    segment: impl FnOnce() -> Segment,
) -> Result<(), Stopped> {
    let before = found.len();
    let result = value.serialize(Finder(found));
    if found.len() > before {
        let segment = segment();
        for path in &mut found[before..] {
            path.push(segment.clone());
        }
    }
    result
}

/// The key serde_json makes of `key`, asked to serde_json itself: a number, a
/// boolean or a unit variant can be a key too.
fn key_segment<K: Serialize + ?Sized>(key: &K) -> Segment {
    struct Entry<'a, K: ?Sized>(&'a K);
    impl<K: Serialize + ?Sized> Serialize for Entry<'_, K> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_map([(self.0, ())])
        }
    }
    match serde_json::to_value(Entry(key)) {
        Ok(serde_json::Value::Object(map)) => {
            map.into_iter().next().map_or(Segment::Refused, |(key, _)| Segment::Key(key))
        }
        _ => Segment::Refused,
    }
}

/// A type's own `Serialize` failed. Its message is dropped: it may quote a
/// value, and serializing the value for good gives it again.
#[derive(Debug)]
struct Stopped;

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the value does not serialize")
    }
}

impl std::error::Error for Stopped {}

impl ser::Error for Stopped {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self
    }
}

struct Finder<'a>(&'a mut Found);

impl<'a> Finder<'a> {
    fn members(self, variant: Option<&'static str>) -> Members<'a> {
        Members { before: self.0.len(), found: self.0, variant, index: 0, key: None }
    }
}

macro_rules! no_number {
    ($($method:ident: $type:ty),* $(,)?) => {
        $(fn $method(self, _: $type) -> Result<(), Stopped> {
            Ok(())
        })*
    };
}

impl<'a> Serializer for Finder<'a> {
    type Ok = ();
    type Error = Stopped;
    type SerializeSeq = Members<'a>;
    type SerializeTuple = Members<'a>;
    type SerializeTupleStruct = Members<'a>;
    type SerializeTupleVariant = Members<'a>;
    type SerializeMap = Members<'a>;
    type SerializeStruct = Members<'a>;
    type SerializeStructVariant = Members<'a>;

    fn serialize_f32(self, value: f32) -> Result<(), Stopped> {
        self.serialize_f64(value.into())
    }

    fn serialize_f64(self, value: f64) -> Result<(), Stopped> {
        if !value.is_finite() {
            self.0.push(Vec::new());
        }
        Ok(())
    }

    // Integers are finite. `serialize_i128` and `serialize_u128` fail unless
    // they are written, and `collect_str` would build the string.
    no_number! {
        serialize_bool: bool,
        serialize_i8: i8,
        serialize_i16: i16,
        serialize_i32: i32,
        serialize_i64: i64,
        serialize_i128: i128,
        serialize_u8: u8,
        serialize_u16: u16,
        serialize_u32: u32,
        serialize_u64: u64,
        serialize_u128: u128,
        serialize_char: char,
        serialize_str: &str,
        serialize_bytes: &[u8],
        serialize_unit_struct: &'static str,
    }

    fn collect_str<T: fmt::Display + ?Sized>(self, _: &T) -> Result<(), Stopped> {
        Ok(())
    }

    fn serialize_none(self) -> Result<(), Stopped> {
        Ok(())
    }

    fn serialize_unit(self) -> Result<(), Stopped> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), Stopped> {
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Stopped> {
        value.serialize(self)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> Result<(), Stopped> {
        value.serialize(self)
    }

    /// `{"Variant": value}`.
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Stopped> {
        search(self.0, value, || Segment::Name(variant))
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Members<'a>, Stopped> {
        Ok(self.members(None))
    }

    fn serialize_tuple(self, _: usize) -> Result<Members<'a>, Stopped> {
        Ok(self.members(None))
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Members<'a>, Stopped> {
        Ok(self.members(None))
    }

    /// `{"Variant": [...]}`.
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Members<'a>, Stopped> {
        Ok(self.members(Some(variant)))
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Members<'a>, Stopped> {
        Ok(self.members(None))
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Members<'a>, Stopped> {
        Ok(self.members(None))
    }

    /// `{"Variant": {...}}`.
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Members<'a>, Stopped> {
        Ok(self.members(Some(variant)))
    }
}

/// The items, entries or fields of a value.
struct Members<'a> {
    found: &'a mut Found,
    /// How many paths there were before this value.
    before: usize,
    /// The variant that holds the members, if any.
    variant: Option<&'static str>,
    index: usize,
    /// The key given by `serialize_key`, until `serialize_value`.
    key: Option<Segment>,
}

impl Members<'_> {
    fn item<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Stopped> {
        let index = self.index;
        self.index += 1;
        search(self.found, value, || Segment::Index(index))
    }

    fn field<T: Serialize + ?Sized>(&mut self, name: &'static str, value: &T) -> Result<(), Stopped> {
        search(self.found, value, || Segment::Name(name))
    }

    fn finish(self) {
        if let Some(variant) = self.variant {
            for path in &mut self.found[self.before..] {
                path.push(Segment::Name(variant));
            }
        }
    }
}

macro_rules! items {
    ($($trait:ident::$method:ident),* $(,)?) => {
        $(impl ser::$trait for Members<'_> {
            type Ok = ();
            type Error = Stopped;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Stopped> {
                self.item(value)
            }

            fn end(self) -> Result<(), Stopped> {
                self.finish();
                Ok(())
            }
        })*
    };
}

items! {
    SerializeSeq::serialize_element,
    SerializeTuple::serialize_element,
    SerializeTupleStruct::serialize_field,
    SerializeTupleVariant::serialize_field,
}

macro_rules! fields {
    ($($trait:ident),* $(,)?) => {
        $(impl ser::$trait for Members<'_> {
            type Ok = ();
            type Error = Stopped;

            fn serialize_field<T: Serialize + ?Sized>(&mut self, name: &'static str, value: &T) -> Result<(), Stopped> {
                self.field(name, value)
            }

            fn end(self) -> Result<(), Stopped> {
                self.finish();
                Ok(())
            }
        })*
    };
}

fields!(SerializeStruct, SerializeStructVariant);

impl ser::SerializeMap for Members<'_> {
    type Ok = ();
    type Error = Stopped;

    fn serialize_key<K: Serialize + ?Sized>(&mut self, key: &K) -> Result<(), Stopped> {
        self.key = Some(key_segment(key));
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Stopped> {
        let key = self.key.take();
        search(self.found, value, || key.unwrap_or(Segment::Refused))
    }

    /// The key is only needed when a number is found in the value.
    fn serialize_entry<K: Serialize + ?Sized, T: Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &T,
    ) -> Result<(), Stopped> {
        search(self.found, value, || key_segment(key))
    }

    fn end(self) -> Result<(), Stopped> {
        self.finish();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::net::Ipv4Addr;

    use serde::Serialize;
    use serde::ser::{SerializeMap as _, SerializeStruct as _};
    use serde_json::{Value, json};

    use super::*;

    /// What serde_json does, as the reference: the paths where the finite
    /// value has a number and the other one `null`.
    fn nulled(finite: &Value, other: &Value, path: &mut String, out: &mut BTreeSet<String>) {
        let len = path.len();
        match (finite, other) {
            (Value::Number(_), Value::Null) => {
                out.insert(display(path).to_owned());
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len());
                for (i, (a, b)) in a.iter().zip(b).enumerate() {
                    path.push_str(&format!("[{i}]"));
                    nulled(a, b, path, out);
                    path.truncate(len);
                }
            }
            (Value::Object(a), Value::Object(b)) => {
                assert!(a.keys().eq(b.keys()));
                for (key, a) in a {
                    push_key(path, key);
                    nulled(a, &b[key], path, out);
                    path.truncate(len);
                }
            }
            (a, b) => assert_eq!(a, b),
        }
    }

    /// Checks the search against serde_json, for each number that is not
    /// finite, and returns the paths.
    fn paths<T: Serialize>(build: impl Fn(f64) -> T) -> Vec<String> {
        let finite = build(1.5);
        assert_eq!(non_finite_paths(&finite), [""; 0]);
        let finite = serde_json::to_value(finite).unwrap();
        let mut all = Vec::new();
        for x in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let value = build(x);
            let found = non_finite_paths(&value);
            let mut expected = BTreeSet::new();
            nulled(&finite, &serde_json::to_value(&value).unwrap(), &mut String::new(), &mut expected);
            assert_eq!(found.iter().cloned().collect::<BTreeSet<_>>(), expected);
            assert_eq!(found.len(), expected.len(), "a path is found twice: {found:?}");
            all.push(found);
        }
        assert!(all.iter().all(|found| *found == all[0]));
        all.swap_remove(0)
    }

    /// A map with keys of any type, given with their value or apart.
    struct Pairs<K, V>(Vec<(K, V)>, bool);

    impl<K: Serialize, V: Serialize> Serialize for Pairs<K, V> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(None)?;
            for (key, value) in &self.0 {
                if self.1 {
                    map.serialize_key(key)?;
                    map.serialize_value(value)?;
                } else {
                    map.serialize_entry(key, value)?;
                }
            }
            map.end()
        }
    }

    fn key_path<K: Serialize + Clone>(key: K) -> String {
        let [together, apart] = [false, true].map(|apart| paths(|x| Pairs(vec![(key.clone(), x)], apart)));
        assert_eq!(together, apart);
        assert_eq!(together.len(), 1);
        together.into_iter().next().unwrap()
    }

    #[derive(Clone, Copy, Serialize)]
    enum Unit {
        #[serde(rename = "eu-west")]
        EuWest,
    }

    #[test]
    fn both_float_types_are_searched() {
        assert_eq!(paths(|x| x), ["(document root)"]);
        assert_eq!(paths(|x| x as f32), ["(document root)"]);
        assert_eq!(paths(|x| (x as f32, x)), ["[0]", "[1]"]);
    }

    #[test]
    fn structs_and_sequences_are_searched() {
        #[derive(Serialize)]
        struct Newtype(f64);
        #[derive(Serialize)]
        struct Tuple(u8, f64);
        #[derive(Serialize)]
        struct Unit;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct All {
            max_limit: f64,
            #[serde(rename = "a.b")]
            renamed: Option<f64>,
            none: Option<f64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            absent: Option<f64>,
            #[serde(skip)]
            _skipped: f64,
            newtype: Newtype,
            tuple: Tuple,
            unit: Unit,
            nothing: (),
            list: Vec<Vec<f64>>,
            array: [f64; 2],
            boxed: Box<Option<Newtype>>,
            text: &'static str,
            letter: char,
            address: Ipv4Addr,
            big: (i128, u128, bool, i64),
        }
        let found = paths(|x| All {
            max_limit: x,
            renamed: Some(x),
            none: None,
            absent: None,
            _skipped: x,
            newtype: Newtype(x),
            tuple: Tuple(1, x),
            unit: Unit,
            nothing: (),
            list: vec![vec![], vec![0.0, x]],
            array: [x, 1.0],
            boxed: Box::new(Some(Newtype(x))),
            text: "NaN",
            letter: 'x',
            address: Ipv4Addr::LOCALHOST,
            big: (-1, 1, true, i64::MIN),
        });
        assert_eq!(found, ["maxLimit", "[\"a.b\"]", "newtype", "tuple[1]", "list[1][1]", "array[0]", "boxed"]);
    }

    #[test]
    fn every_form_of_enum_is_searched() {
        #[derive(Serialize)]
        enum External {
            Newtype(f64),
            Tuple(u8, f64),
            Struct {
                ratio: f64,
                list: Vec<f64>,
            },
            #[serde(rename = "a b")]
            Renamed(f64),
            Unit,
        }
        #[derive(Serialize)]
        #[serde(tag = "type")]
        enum Internal {
            Struct { ratio: f64 },
            Newtype(BTreeMap<String, f64>),
        }
        #[derive(Serialize)]
        #[serde(tag = "type", content = "value")]
        enum Adjacent {
            Newtype(f64),
            Tuple(u8, f64),
            Struct { ratio: f64 },
        }
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Untagged {
            Newtype(f64),
            Struct { ratio: f64 },
        }
        use External as E;
        assert_eq!(
            paths(|x| [E::Newtype(x), E::Tuple(1, x), E::Struct { ratio: x, list: vec![x] }, E::Renamed(x), E::Unit]),
            ["[0].Newtype", "[1].Tuple[1]", "[2].Struct.ratio", "[2].Struct.list[0]", "[3][\"a b\"]"]
        );
        assert_eq!(
            paths(|x| [Internal::Struct { ratio: x }, Internal::Newtype([("a".to_owned(), x)].into())]),
            ["[0].ratio", "[1].a"]
        );
        assert_eq!(
            paths(|x| [Adjacent::Newtype(x), Adjacent::Tuple(1, x), Adjacent::Struct { ratio: x }]),
            ["[0].value", "[1].value[1]", "[2].value.ratio"]
        );
        assert_eq!(paths(|x| [Untagged::Newtype(x), Untagged::Struct { ratio: x }]), ["[0]", "[1].ratio"]);
    }

    #[test]
    fn flattened_fields_have_the_path_they_are_written_at() {
        #[derive(Serialize)]
        enum Choice {
            Some { ratio: f64 },
        }
        #[derive(Serialize)]
        struct Inner {
            limit: f64,
        }
        #[derive(Serialize)]
        struct Outer {
            #[serde(flatten)]
            inner: Inner,
            #[serde(flatten)]
            choice: Choice,
            #[serde(flatten)]
            rest: BTreeMap<String, f64>,
        }
        let found = paths(|x| Outer {
            inner: Inner { limit: x },
            choice: Choice::Some { ratio: x },
            rest: [("a/b".to_owned(), x)].into(),
        });
        assert_eq!(found, ["limit", "Some.ratio", "[\"a/b\"]"]);
    }

    #[test]
    fn a_key_is_shown_as_serde_json_writes_it() {
        #[derive(Clone, Serialize)]
        struct Newtype(&'static str);
        assert_eq!(key_path("eu-west"), "eu-west");
        assert_eq!(key_path("a.b"), r#"["a.b"]"#);
        assert_eq!(key_path(""), r#"[""]"#);
        assert_eq!(key_path("a\"]\nb"), r#"["a\"]\nb"]"#);
        assert_eq!(key_path("…"), r#"["…"]"#);
        assert_eq!(key_path(7_u8), r#"["7"]"#);
        assert_eq!(key_path(-7_i64), r#"["-7"]"#);
        assert_eq!(key_path(u128::MAX), r#"["340282366920938463463374607431768211455"]"#);
        assert_eq!(key_path(i128::MIN), r#"["-170141183460469231731687303715884105728"]"#);
        assert_eq!(key_path(1.5_f64), r#"["1.5"]"#);
        assert_eq!(key_path(1.0_f32), r#"["1.0"]"#);
        assert_eq!(key_path(true), "true");
        assert_eq!(key_path('/'), r#"["/"]"#);
        assert_eq!(key_path(Unit::EuWest), "eu-west");
        assert_eq!(key_path(Newtype("a")), "a");
        assert_eq!(key_path(Ipv4Addr::LOCALHOST), r#"["127.0.0.1"]"#);
        // A list and a map with the same positions.
        assert_eq!(paths(|x| [x]), ["[0]"]);
        assert_eq!(paths(|x| HashMap::from([(0, x)])), [r#"["0"]"#]);
    }

    #[test]
    fn a_key_serde_json_refuses_is_not_shown() {
        for apart in [false, true] {
            for found in [
                non_finite_paths(&Pairs(vec![((), f64::NAN)], apart)),
                non_finite_paths(&Pairs(vec![(None::<&str>, f64::NAN)], apart)),
                non_finite_paths(&Pairs(vec![(["KEY-MARKER"], f64::NAN)], apart)),
                non_finite_paths(&Pairs(vec![(Some(["KEY-MARKER"]), f64::NAN)], apart)),
                non_finite_paths(&Pairs(vec![(f64::NAN, f64::NAN)], apart)),
                non_finite_paths(&Pairs(vec![(Some(f64::NAN), f64::NAN)], apart)),
            ] {
                assert_eq!(found, ["[…]"]);
            }
            // Alone, such a key is left to serde_json, which fails.
            let key = Pairs(vec![(f64::NAN, 1)], apart);
            assert_eq!(non_finite_paths(&key), [""; 0]);
            assert!(serde_json::to_value(&key).is_err());
        }
    }

    /// serde_json's `to_string` accepts a key in `Some`; its `to_value` does
    /// since 1.0.158, and refuses it before. The number is found with both:
    /// only the way its key is shown differs.
    #[test]
    fn a_number_under_a_key_in_some_is_found() {
        for apart in [false, true] {
            let map = |x: f64| Pairs(vec![(Some("a"), x)], apart);
            assert_eq!(serde_json::to_string(&map(1.5)).unwrap(), r#"{"a":1.5}"#);
            let path = match serde_json::to_value(map(1.5)) {
                Ok(value) => {
                    assert_eq!(value, json!({"a": 1.5}));
                    "a"
                }
                Err(error) => {
                    assert_eq!(error.to_string(), "key must be a string");
                    "[…]"
                }
            };
            assert_eq!(non_finite_paths(&map(1.5)), [""; 0]);
            for x in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                assert_eq!(non_finite_paths(&map(x)), [path]);
            }
        }
    }

    #[test]
    fn a_value_that_fails_to_serialize_gives_what_was_found_before() {
        struct Fails;
        impl Serialize for Fails {
            fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(ser::Error::custom("VALUE-MARKER"))
            }
        }
        struct Partly;
        impl Serialize for Partly {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut fields = serializer.serialize_struct("Partly", 3)?;
                fields.serialize_field("before", &f64::NAN)?;
                fields.serialize_field("fails", &Fails)?;
                fields.serialize_field("after", &f64::NAN)?;
                fields.end()
            }
        }
        assert_eq!(non_finite_paths(&Fails), [""; 0]);
        assert_eq!(non_finite_paths(&Partly), ["before"]);
        assert!(serde_json::to_value(Partly).is_err());
    }

    #[test]
    fn finite_numbers_and_nulls_are_accepted() {
        let floats = [f64::MAX, f64::MIN, f64::MIN_POSITIVE, 5e-324, -0.0, 0.0];
        assert_eq!(non_finite_paths(&floats), [""; 0]);
        assert_eq!(non_finite_paths(&[f32::MAX, f32::MIN, f32::MIN_POSITIVE, 1e-45, -0.0]), [""; 0]);
        assert_eq!(non_finite_paths(&(None::<f64>, (), "NaN", u64::MAX, i128::MIN)), [""; 0]);
        // Bytes are integers.
        struct Bytes;
        impl Serialize for Bytes {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_bytes(&[0, 255])
            }
        }
        assert_eq!(non_finite_paths(&Bytes), [""; 0]);
    }

    /// The limit the documentation states.
    #[test]
    fn a_number_that_is_already_null_is_not_seen() {
        let value = json!({"ratio": f64::NAN, "n": 1.5, "big": u64::MAX});
        assert_eq!(value["ratio"], Value::Null);
        assert_eq!(non_finite_paths(&value), [""; 0]);
    }

    /// The other limit: a key written twice, where the last one wins.
    #[test]
    fn a_number_that_is_replaced_is_still_reported() {
        let twice = Pairs(vec![("a", f64::NAN), ("a", 1.0)], false);
        assert_eq!(serde_json::to_value(&twice).unwrap(), json!({"a": 1.0}));
        assert_eq!(non_finite_paths(&twice), ["a"]);
    }
}
