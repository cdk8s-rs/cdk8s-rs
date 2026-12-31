//! IR → Rust source.

use std::collections::BTreeSet;

use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::{format_ident, quote};

use crate::ir::{Alias, Checks, Enum, Field, Item, Module, Root, Struct, Ty, TyKind, builder_name, fields_module_name};

pub fn emit(modules: &[Module]) -> syn::Result<String> {
    let modules = modules.iter().map(module);
    let tokens = quote! {
        // Users need a subset of the generated types and builders.
        #![allow(dead_code, clippy::all, clippy::pedantic, rustdoc::all)]
        #(#modules)*
    };
    Ok(prettyplease::unparse(&syn::parse2(tokens)?))
}

fn module(module: &Module) -> TokenStream {
    let name = ident(&module.name);
    let tys = || module.items.iter().flat_map(item_types);
    let has = |pred: fn(&TyKind) -> bool| tys().any(|ty| ty.any(pred));

    let mut uses = vec![quote!(
        use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
    )];
    if has(|k| matches!(k, TyKind::IntOrString)) {
        uses.push(quote!(
            use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
        ));
    }
    let extra_fields = module.items.iter().any(|i| matches!(i, Item::Struct(s) if s.extra_fields));
    if extra_fields || has(|k| matches!(k, TyKind::Map(_))) {
        uses.push(quote!(
            use std::collections::BTreeMap;
        ));
    }
    if extra_fields || has(|k| matches!(k, TyKind::Json)) {
        uses.push(quote!(
            use serde_json::Value;
        ));
    }
    uses.push(quote!(
        use serde::{Deserialize, Serialize};
    ));
    let has_required = module.items.iter().any(|i| match i {
        Item::Root(r) => r.fields.iter().any(|f| f.required),
        Item::Struct(s) => s.fields.iter().any(|f| f.required),
        Item::Enum(_) | Item::Alias(_) => false,
    });
    if has_required {
        uses.push(quote!(
            use cdk8s_core::__builder::{IsSet, IsUnset, Set, Unset};
        ));
    }
    let validated: BTreeSet<String> = module
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Struct(_) | Item::Alias(_) if struct_needs_validation(&module.items, item_name(i)) => {
                Some(item_name(i).to_owned())
            }
            _ => None,
        })
        .collect();
    let root_checks = module
        .items
        .iter()
        .any(|i| matches!(i, Item::Root(r) if r.fields.iter().any(|f| f.ty.needs_validation(&validated))));
    uses.push(match (!validated.is_empty(), root_checks) {
        (true, _) => quote!(
            use cdk8s_core::{Problem, Resource, Validate};
        ),
        (false, true) => quote!(
            use cdk8s_core::{Problem, Resource};
        ),
        (false, false) => quote!(
            use cdk8s_core::Resource;
        ),
    });

    let items = module.items.iter().map(|item| match item {
        Item::Root(root) => root_item(root, &module.items),
        Item::Struct(s) => struct_item(s, &module.items),
        Item::Enum(e) => enum_item(e),
        Item::Alias(a) => alias_item(a, &module.items),
    });
    quote! {
        pub mod #name {
            #(#uses)*
            #(#items)*
        }
    }
}

fn item_types(item: &Item) -> Box<dyn Iterator<Item = &Ty> + '_> {
    match item {
        Item::Root(root) => Box::new(root.fields.iter().map(|f| &f.ty)),
        Item::Struct(s) => Box::new(s.fields.iter().map(|f| &f.ty)),
        Item::Enum(_) | Item::Alias(_) => Box::new(std::iter::empty()),
    }
}

impl Ty {
    fn any(&self, pred: fn(&TyKind) -> bool) -> bool {
        pred(&self.kind)
            || match &self.kind {
                TyKind::List(inner) | TyKind::Map(inner) => inner.any(pred),
                _ => false,
            }
    }
}

fn root_item(root: &Root, items: &[Item]) -> TokenStream {
    let name = ident(&root.name);
    let doc = docs(root.doc.as_deref());
    let deprecated = root.deprecated.as_ref().map(|note| quote!(#[deprecated(note = #note)]));
    let (api_version, kind, namespaced) = (&root.api_version, &root.kind, root.namespaced);
    let fields = root.fields.iter().map(field);
    let default = derive_default(&root.fields);
    let builder = builder(&root.name, &root.fields, &[(ident("metadata"), quote!(ObjectMeta))], true);

    let field_count = 3 + root.fields.len();
    let serialize_fields = root.fields.iter().map(|f| {
        let (json, id) = (&f.json, ident(&f.ident));
        if f.required {
            quote!(state.serialize_field(#json, &self.#id)?;)
        } else {
            quote! {
                match &self.#id {
                    Some(value) => state.serialize_field(#json, value)?,
                    None => state.skip_field(#json)?,
                }
            }
        }
    });
    let checks: Vec<_> = root.fields.iter().filter_map(|f| field_checks(f, |json| quote!(#json), items)).collect();
    let validate = (!checks.is_empty()).then(|| {
        quote! {
            fn validate(&self, problems: &mut Vec<Problem>) {
                #(#checks)*
            }
        }
    });

    quote! {
        #doc
        #deprecated
        #[derive(Clone, Debug, #default PartialEq, Deserialize)]
        pub struct #name {
            #[serde(default)]
            pub metadata: ObjectMeta,
            #(#fields)*
        }

        #[allow(deprecated)]
        impl Resource for #name {
            const API_VERSION: &'static str = #api_version;
            const KIND: &'static str = #kind;
            const NAMESPACED: bool = #namespaced;

            fn name(&self) -> Option<&str> {
                self.metadata.name.as_deref()
            }

            fn set_name(&mut self, name: String) {
                self.metadata.name = Some(name);
            }

            #validate
        }

        #[allow(deprecated)]
        impl Serialize for #name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeStruct;
                let mut state = serializer.serialize_struct(#kind, #field_count)?;
                state.serialize_field("apiVersion", <Self as Resource>::API_VERSION)?;
                state.serialize_field("kind", <Self as Resource>::KIND)?;
                state.serialize_field("metadata", &self.metadata)?;
                #(#serialize_fields)*
                state.end()
            }
        }

        #builder
    }
}

fn struct_item(s: &Struct, items: &[Item]) -> TokenStream {
    let name = ident(&s.name);
    let doc = docs(s.doc.as_deref());
    let fields = s.fields.iter().map(field);
    let default = derive_default(&s.fields);
    let extra_member = s.extra_fields.then(|| (ident("extra_fields"), quote!(BTreeMap<String, Value>)));
    let builder = builder(&s.name, &s.fields, extra_member.as_slice(), false);
    let extra = s.extra_fields.then(|| {
        quote! {
            /// Fields not described by the schema (`x-kubernetes-preserve-unknown-fields`).
            #[serde(flatten)]
            pub extra_fields: BTreeMap<String, Value>,
        }
    });

    let validate = s.needs_validation.then(|| {
        let checks = s.fields.iter().filter_map(|f| {
            let format = format!("{{path}}.{}", f.json.replace('{', "{{").replace('}', "}}"));
            field_checks(f, |_| quote!(format!(#format)), items)
        });
        quote! {
            impl Validate for #name {
                fn validate(&self, path: &str, problems: &mut Vec<Problem>) {
                    #(#checks)*
                }
            }
        }
    });

    quote! {
        #doc
        #[derive(Clone, Debug, #default PartialEq, Serialize, Deserialize)]
        pub struct #name {
            #(#fields)*
            #extra
        }
        #validate
        #builder
    }
}

fn enum_item(e: &Enum) -> TokenStream {
    let name = ident(&e.name);
    let doc = docs(Some(&e.doc));
    let variants = e.variants.iter().enumerate().map(|(i, v)| {
        let id = ident(&v.ident);
        let value = &v.value;
        let default = (Some(i) == e.default).then(|| quote!(#[default]));
        let rename = (v.ident != v.value).then(|| quote!(#[serde(rename = #value)]));
        quote!(#default #rename #id,)
    });
    let derive_default = e.default.is_some().then(|| quote!(Default,));
    quote! {
        #doc
        #[derive(Clone, Copy, Debug, #derive_default PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum #name {
            #(#variants)*
        }
    }
}

/// A typestate builder: `Type::builder()`, one setter per field, `build()`.
///
/// Each required field is a type parameter of the builder, `Unset` until its
/// setter makes it `Set`. The bounds sit in method `where` clauses so that a
/// missing or repeated field is reported with the messages of
/// `cdk8s_core::__builder`, naming the field. `defaulted` are non-`Option`
/// members that start from `Default` (`metadata`, `extra_fields`).
fn builder(name: &str, fields: &[Field], defaulted: &[(Ident, TokenStream)], root: bool) -> TokenStream {
    let builder = ident(&builder_name(name));
    let fields_mod = ident(&fields_module_name(name));
    let name_id = ident(name);
    let (required, optional): (Vec<&Field>, Vec<&Field>) = fields.iter().partition(|f| f.required);

    // Setters are named after their field, except where that would clash
    // with `build()`.
    let mut taken: BTreeSet<String> =
        fields.iter().map(|f| f.ident.clone()).chain(defaulted.iter().map(|(i, _)| i.to_string())).collect();
    let mut setter = |field: &str| {
        if field != "build" {
            return ident(field);
        }
        let mut name = "build_".to_owned();
        while !taken.insert(name.clone()) {
            name.push('_');
        }
        ident(&name)
    };

    let req_ids: Vec<Ident> = required.iter().map(|f| ident(&f.ident)).collect();
    let req_setters: Vec<Ident> = required.iter().map(|f| setter(&f.ident)).collect();
    let req_tys: Vec<TokenStream> = required.iter().map(|f| ty(&f.ty.kind)).collect();
    let opt_ids: Vec<Ident> = optional.iter().map(|f| ident(&f.ident)).collect();
    let opt_setters: Vec<Ident> = optional.iter().map(|f| setter(&f.ident)).collect();
    let opt_tys: Vec<TokenStream> = optional.iter().map(|f| ty(&f.ty.kind)).collect();
    let opt_docs = optional.iter().map(|f| {
        let doc = format!(" Sets [`{name}::{}`].", f.ident.trim_start_matches("r#"));
        quote!(#[doc = #doc])
    });
    let (def_ids, def_tys): (Vec<&Ident>, Vec<&TokenStream>) = defaulted.iter().map(|(i, t)| (i, t)).unzip();
    let def_setters: Vec<Ident> = def_ids.iter().map(|i| setter(&i.to_string())).collect();
    let def_docs = def_ids.iter().map(|i| {
        let doc = format!(" Sets [`{name}::{i}`].");
        quote!(#[doc = #doc])
    });
    let params: Vec<Ident> = (0..required.len()).map(|i| format_ident!("F{i}")).collect();
    let allow_deprecated = root.then(|| quote!(#[allow(deprecated)]));

    let markers = (!required.is_empty()).then(|| {
        quote! {
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            pub mod #fields_mod {
                #(pub struct #req_ids;)*
            }
        }
    });
    let defaults: Vec<TokenStream> = req_ids.iter().map(|f| quote!(Unset<#fields_mod::#f>)).collect();
    let required_setters = required.iter().enumerate().map(|(i, f)| {
        let (id, setter, t, p) = (&req_ids[i], &req_setters[i], &req_tys[i], &params[i]);
        let after =
            params.iter().enumerate().map(|(j, p)| if j == i { quote!(Set<#t, #fields_mod::#id>) } else { quote!(#p) });
        let moves = req_ids
            .iter()
            .enumerate()
            .map(|(j, r)| if j == i { quote!(#r: Set::new(value.into())) } else { quote!(#r: self.#r) });
        let doc = match &f.doc {
            Some(text) => docs(Some(text)),
            None => {
                let text = format!(" Sets [`{name}::{}`]. Required.", f.ident.trim_start_matches("r#"));
                quote!(#[doc = #text])
            }
        };
        quote! {
            #doc
            pub fn #setter(self, value: impl Into<#t>) -> #builder<#(#after),*>
            where
                #p: IsUnset,
            {
                #builder { #(#moves,)* #(#opt_ids: self.#opt_ids,)* #(#def_ids: self.#def_ids,)* }
            }
        }
    });
    let build_bounds = (!params.is_empty()).then(|| quote!(where #(#params: IsSet<#req_tys>),*));
    let builder_doc = if required.is_empty() {
        format!(" Builder for [`{name}`]. No field is required.")
    } else {
        format!(" Builder for [`{name}`]. `build()` is available once every required field is set.")
    };

    quote! {
        #markers

        #allow_deprecated
        impl #name_id {
            /// Starts a builder. Required fields must be set before `build()`.
            pub fn builder() -> #builder {
                #builder {
                    #(#req_ids: Unset::new(),)*
                    #(#opt_ids: None,)*
                    #(#def_ids: Default::default(),)*
                }
            }
        }

        #[doc = #builder_doc]
        #[must_use]
        pub struct #builder<#(#params = #defaults),*> {
            #(#req_ids: #params,)*
            #(#opt_ids: Option<#opt_tys>,)*
            #(#def_ids: #def_tys,)*
        }

        #allow_deprecated
        impl<#(#params),*> #builder<#(#params),*> {
            #(#required_setters)*
            #(
                #opt_docs
                pub fn #opt_setters(mut self, value: impl Into<#opt_tys>) -> Self {
                    self.#opt_ids = Some(value.into());
                    self
                }
            )*
            #(
                #def_docs
                pub fn #def_setters(mut self, value: impl Into<#def_tys>) -> Self {
                    self.#def_ids = value.into();
                    self
                }
            )*
            /// Builds the value.
            pub fn build(self) -> #name_id #build_bounds {
                #name_id {
                    #(#req_ids: self.#req_ids.into_value(),)*
                    #(#opt_ids: self.#opt_ids,)*
                    #(#def_ids: self.#def_ids,)*
                }
            }
        }
    }
}

/// `Default` only when it cannot invent a value: no field is required.
fn derive_default(fields: &[Field]) -> Option<TokenStream> {
    (!fields.iter().any(|f| f.required)).then(|| quote!(Default,))
}

fn field(f: &Field) -> TokenStream {
    let id = ident(&f.ident);
    let doc = docs(f.doc.as_deref());
    let json = &f.json;
    let mut ty = ty(&f.ty.kind);

    let mut serde = Vec::new();
    if f.ident.trim_start_matches("r#") != f.json {
        serde.push(quote!(rename = #json));
    }
    if !f.required {
        serde.extend([quote!(default), quote!(skip_serializing_if = "Option::is_none")]);
        ty = quote!(Option<#ty>);
    }
    let attr = (!serde.is_empty()).then(|| quote!(#[serde(#(#serde),*)]));
    quote!(#doc #attr pub #id: #ty,)
}

fn ty(kind: &TyKind) -> TokenStream {
    match kind {
        TyKind::String => quote!(String),
        TyKind::I32 => quote!(i32),
        TyKind::I64 => quote!(i64),
        TyKind::F64 => quote!(f64),
        TyKind::Bool => quote!(bool),
        TyKind::IntOrString => quote!(IntOrString),
        TyKind::Json => quote!(Value),
        TyKind::Struct(name) | TyKind::Enum(name) => {
            let id = ident(name);
            quote!(#id)
        }
        TyKind::List(inner) => {
            let inner = ty(&inner.kind);
            quote!(Vec<#inner>)
        }
        TyKind::Map(inner) => {
            let inner = ty(&inner.kind);
            quote!(BTreeMap<String, #inner>)
        }
    }
}

/// Validation statements for one field, or `None` if it has nothing to check.
fn field_checks(f: &Field, path: impl Fn(&str) -> TokenStream, items: &[Item]) -> Option<TokenStream> {
    let id = ident(&f.ident);
    let path = path(&f.json);
    let inner = checks(quote!(value), &path, &f.ty, items, 0)?;
    if f.required {
        Some(quote!({ let value = &self.#id; #inner }))
    } else {
        Some(quote!(if let Some(value) = &self.#id { #inner }))
    }
}

/// `value` is an expression of type `&T`; `path` evaluates to the JSON path.
fn checks(value: TokenStream, path: &TokenStream, ty: &Ty, items: &[Item], depth: usize) -> Option<TokenStream> {
    let mut out = constraint_checks(&value, path, &ty.kind, &ty.checks);

    match &ty.kind {
        TyKind::Struct(name) if struct_needs_validation(items, name) => {
            out.push(quote!(Validate::validate(#value, &#path, problems);));
        }
        TyKind::List(inner) => {
            let (i, item) = (format_ident!("i{depth}"), format_ident!("item{depth}"));
            let inner_path = quote!(format!("{}[{}]", #path, #i));
            if let Some(inner) = checks(quote!(#item), &inner_path, inner, items, depth + 1) {
                out.push(quote!(for (#i, #item) in #value.iter().enumerate() { #inner }));
            }
        }
        TyKind::Map(inner) => {
            let (key, item) = (format_ident!("key{depth}"), format_ident!("item{depth}"));
            let inner_path = quote!(format!("{}.{}", #path, #key));
            if let Some(inner) = checks(quote!(#item), &inner_path, inner, items, depth + 1) {
                out.push(quote!(for (#key, #item) in #value { #inner }));
            }
        }
        _ => {}
    }
    (!out.is_empty()).then(|| quote!(#(#out)*))
}

fn constraint_checks(value: &TokenStream, path: &TokenStream, kind: &TyKind, c: &Checks) -> Vec<TokenStream> {
    let mut out = Vec::new();
    let mut check = |condition: TokenStream, message: String| {
        out.push(quote!(if #condition { problems.push(Problem::new(#path, #message)); }));
    };

    match kind {
        TyKind::I32 | TyKind::I64 => {
            let (lo, hi) = if matches!(kind, TyKind::I32) {
                (f64::from(i32::MIN), f64::from(i32::MAX))
            } else {
                (i64::MIN as f64, i64::MAX as f64)
            };
            // Exclusive or fractional bounds become inclusive integer bounds.
            if let Some((min, exclusive)) = c.minimum {
                let min = if exclusive { min.floor() + 1.0 } else { min.ceil() };
                if min > lo {
                    let lit = int_literal(min);
                    check(quote!(*#value < #lit), format!("must be at least {min}"));
                }
            }
            if let Some((max, exclusive)) = c.maximum {
                let max = if exclusive { max.ceil() - 1.0 } else { max.floor() };
                if max < hi {
                    let lit = int_literal(max);
                    check(quote!(*#value > #lit), format!("must be at most {max}"));
                }
            }
        }
        TyKind::F64 => {
            if let Some((min, exclusive)) = c.minimum {
                let lit = Literal::f64_unsuffixed(min);
                if exclusive {
                    check(quote!(*#value <= #lit), format!("must be greater than {min}"));
                } else {
                    check(quote!(*#value < #lit), format!("must be at least {min}"));
                }
            }
            if let Some((max, exclusive)) = c.maximum {
                let lit = Literal::f64_unsuffixed(max);
                if exclusive {
                    check(quote!(*#value >= #lit), format!("must be less than {max}"));
                } else {
                    check(quote!(*#value > #lit), format!("must be at most {max}"));
                }
            }
        }
        TyKind::String | TyKind::List(_) | TyKind::Map(_) => {
            let (len, unit) = match kind {
                TyKind::String => (quote!(#value.chars().count()), "characters"),
                TyKind::List(_) => (quote!(#value.len()), "items"),
                _ => (quote!(#value.len()), "entries"),
            };
            if let Some(min) = c.min_len {
                let lit = Literal::u64_unsuffixed(min);
                check(quote!(#len < #lit), format!("must have at least {min} {unit}"));
            }
            if let Some(max) = c.max_len {
                let lit = Literal::u64_unsuffixed(max);
                check(quote!(#len > #lit), format!("must have at most {max} {unit}"));
            }
        }
        _ => {}
    }
    out
}

fn int_literal(value: f64) -> Literal {
    Literal::i64_unsuffixed(value as i64)
}

fn struct_needs_validation(items: &[Item], name: &str) -> bool {
    items.iter().any(|i| match i {
        Item::Struct(s) => s.name == name && s.needs_validation,
        Item::Alias(a) => a.name == name && struct_needs_validation(items, &a.target),
        _ => false,
    })
}

fn item_name(item: &Item) -> &str {
    match item {
        Item::Root(r) => &r.name,
        Item::Struct(s) => &s.name,
        Item::Enum(e) => &e.name,
        Item::Alias(a) => &a.name,
    }
}

/// `pub type Name = Target;`, plus the same for the builder of a struct, so
/// that every name of the unshared code stays valid.
fn alias_item(a: &Alias, items: &[Item]) -> TokenStream {
    let (name, target) = (ident(&a.name), ident(&a.target));
    let doc = docs(Some(&a.doc));
    let builder = items.iter().find_map(|i| match i {
        Item::Struct(s) if s.name == a.target => Some(s),
        _ => None,
    });
    let builder = builder.map(|s| {
        let alias = ident(&builder_name(&a.name));
        let target_builder = ident(&builder_name(&a.target));
        let fields_mod = ident(&fields_module_name(&a.target));
        let required: Vec<Ident> = s.fields.iter().filter(|f| f.required).map(|f| ident(&f.ident)).collect();
        let params: Vec<Ident> = (0..required.len()).map(|i| format_ident!("F{i}")).collect();
        let doc = format!(" Builder for [`{}`]: the same as [`{}`].", a.name, builder_name(&a.target));
        quote! {
            #[doc = #doc]
            pub type #alias<#(#params = Unset<#fields_mod::#required>),*> = #target_builder<#(#params),*>;
        }
    });
    quote! {
        #doc
        pub type #name = #target;
        #builder
    }
}

/// One `#[doc]` attribute per line; prettyplease renders them as `///`.
///
/// Schema descriptions are Markdown written for humans, not rustdoc:
/// indented blocks and bare code fences would become doctests, so fences
/// are tagged `text` and leading indentation is dropped.
fn docs(text: Option<&str>) -> TokenStream {
    let Some(text) = text else { return TokenStream::new() };
    let mut in_fence = false;
    let lines = text.lines().map(|line| {
        let line = line.trim_start();
        let line = if let Some(lang) = line.strip_prefix("```") {
            in_fence = !in_fence;
            if in_fence && lang.trim().is_empty() { "```text".to_owned() } else { line.to_owned() }
        } else {
            line.to_owned()
        };
        let line = if line.is_empty() { line } else { format!(" {line}") };
        quote!(#[doc = #line])
    });
    let mut tokens: TokenStream = lines.collect();
    if in_fence {
        tokens.extend(quote!(#[doc = " ```"]));
    }
    tokens
}

/// Builds an identifier, handling raw identifiers (`r#type`). Every name
/// derived from the CRD has gone through [`crate::ir::identifier`], so this
/// cannot panic.
fn ident(name: &str) -> Ident {
    debug_assert_eq!(crate::ir::identifier(name.trim_start_matches("r#"), true).as_deref(), Ok(name));
    match name.strip_prefix("r#") {
        Some(raw) => Ident::new_raw(raw, Span::call_site()),
        None => Ident::new(name, Span::call_site()),
    }
}
