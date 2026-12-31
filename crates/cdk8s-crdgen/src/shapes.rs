//! Shape sharing (E4): identical nested types of one CRD version are
//! generated once.
//!
//! Two structs share a type only when all of this is equal:
//!
//! - the same Rust type, recursively: field JSON names and identifiers,
//!   required set, field kinds, enum values and defaults, unknown-field
//!   handling;
//! - the same validation checks;
//! - the same documentation, of the struct and of every field.
//!
//! The scope is one CRD version: the items of one root kind. Sharing never
//! crosses CRDs, so a schema change in one CRD cannot change the types of
//! another. Root kinds are never shared.
//!
//! The struct with the smallest name in a group is generated; every other
//! member becomes `pub type <name> = <that struct>;`, so every name that
//! existed before stays usable, builders included (`<name>::builder()`).
//! The enums of an aliased struct are aliased to the matching enums of the
//! generated one, so its fields keep accepting the same values. Enums are
//! never shared on their own: their documentation names their JSON path.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::ir::{Alias, Item, Ty, TyKind};

/// Replaces duplicate structs of one root kind's items by aliases.
pub fn share(items: &mut [Item]) {
    let index: BTreeMap<String, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            Item::Struct(s) => Some((s.name.clone(), i)),
            Item::Enum(e) => Some((e.name.clone(), i)),
            _ => None,
        })
        .collect();

    let mut keys = Keys { items, index: &index, classes: BTreeMap::new(), memo: BTreeMap::new() };
    let mut groups: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for item in items.iter() {
        if let Item::Struct(s) = item {
            let class = keys.struct_class(&s.name);
            groups.entry(class).or_default().push(s.name.clone());
        }
    }

    // Member → generated struct; enums follow their struct.
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    for mut members in groups.into_values().filter(|m| m.len() > 1) {
        members.sort();
        let target = members[0].clone();
        for member in &members[1..] {
            alias_enums(items, &index, member, &target, &mut aliases);
            aliases.insert(member.clone(), target.clone());
        }
    }

    for item in items.iter_mut() {
        let (name, doc) = match item {
            Item::Struct(s) => (s.name.clone(), s.doc.clone()),
            Item::Enum(e) => (e.name.clone(), Some(e.doc.clone())),
            _ => continue,
        };
        if let Some(target) = aliases.get(&name) {
            let mut doc = doc.map(|d| format!("{d}\n\n")).unwrap_or_default();
            let _ = write!(
                doc,
                "Same type as [`{target}`]: this CRD version declares it identically in several\n\
                 places, and it is generated once. Do not rely on two such names being the same\n\
                 type; they become distinct types when their schemas diverge."
            );
            *item = Item::Alias(Alias { name, target: target.clone(), doc });
        }
    }
}

/// Aliases each enum of struct `member` to the enum at the same place in
/// `target`. The two structs have equal keys, so their fields line up.
fn alias_enums(
    items: &[Item],
    index: &BTreeMap<String, usize>,
    member: &str,
    target: &str,
    aliases: &mut BTreeMap<String, String>,
) {
    let fields = |name: &str| match &items[index[name]] {
        Item::Struct(s) => &s.fields,
        _ => unreachable!("{name} is a struct"),
    };
    for (m, t) in fields(member).iter().zip(fields(target)) {
        alias_enums_in(&m.ty, &t.ty, aliases);
    }
}

fn alias_enums_in(member: &Ty, target: &Ty, aliases: &mut BTreeMap<String, String>) {
    match (&member.kind, &target.kind) {
        (TyKind::Enum(m), TyKind::Enum(t)) if m != t => {
            aliases.insert(m.clone(), t.clone());
        }
        (TyKind::List(m), TyKind::List(t)) | (TyKind::Map(m), TyKind::Map(t)) => alias_enums_in(m, t, aliases),
        // Nested structs are equal too, and are grouped on their own.
        _ => {}
    }
}

/// Interns K2 keys: two structs get the same class exactly when they may
/// share a type.
struct Keys<'a> {
    items: &'a [Item],
    index: &'a BTreeMap<String, usize>,
    classes: BTreeMap<String, usize>,
    memo: BTreeMap<String, usize>,
}

impl Keys<'_> {
    fn struct_class(&mut self, name: &str) -> usize {
        if let Some(&class) = self.memo.get(name) {
            return class;
        }
        let Item::Struct(s) = &self.items[self.index[name]] else { unreachable!("{name} is a struct") };
        let mut key = format!("struct doc={:?} extra_fields={}", s.doc, s.extra_fields);
        for f in &s.fields {
            let ty = self.ty_key(&f.ty);
            let _ = write!(key, "\n{:?} {} required={} doc={:?} {ty}", f.json, f.ident, f.required, f.doc);
        }
        let next = self.classes.len();
        let class = *self.classes.entry(key).or_insert(next);
        self.memo.insert(name.to_owned(), class);
        class
    }

    fn ty_key(&mut self, ty: &Ty) -> String {
        let kind = match &ty.kind {
            TyKind::String => "string".to_owned(),
            TyKind::I32 => "i32".to_owned(),
            TyKind::I64 => "i64".to_owned(),
            TyKind::F64 => "f64".to_owned(),
            TyKind::Bool => "bool".to_owned(),
            TyKind::IntOrString => "int-or-string".to_owned(),
            TyKind::Json => "json".to_owned(),
            TyKind::Struct(name) => format!("struct#{}", self.struct_class(name)),
            TyKind::Enum(name) => match &self.items[self.index[name]] {
                Item::Enum(e) => {
                    let values: Vec<(&str, &str)> =
                        e.variants.iter().map(|v| (v.ident.as_str(), v.value.as_str())).collect();
                    format!("enum{values:?} default={:?}", e.default)
                }
                _ => unreachable!("{name} is an enum"),
            },
            TyKind::List(inner) => format!("list<{}>", self.ty_key(inner)),
            TyKind::Map(inner) => format!("map<{}>", self.ty_key(inner)),
        };
        format!("{kind} checks={:?}", ty.checks)
    }
}
