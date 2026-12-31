//! An app-wide transform: every image is pinned by the digest recorded in
//! `images.lock`, whoever created the object (Rust code, an `Include`, a Helm
//! chart). An image missing from the lock fails the synthesis: nothing is
//! deployed by tag.

use std::collections::BTreeMap;

use cdk8s_core::ApiObject;
use serde_json::Value;

/// `images.lock`: one `<image> <digest>` per line, `#` for comments.
#[derive(Clone, Debug, Default)]
pub struct ImageLock(BTreeMap<String, String>);

impl ImageLock {
    /// Refuses a malformed line, a duplicate image or a digest that is not
    /// `sha256:` and 64 lowercase hexadecimal digits.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut images = BTreeMap::new();
        for (number, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l.trim())) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let [image, digest] = line.split_whitespace().collect::<Vec<_>>()[..] else {
                return Err(format!("line {number}: expected `<image> <digest>`"));
            };
            let hex = digest.strip_prefix("sha256:").unwrap_or_default();
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                return Err(format!("line {number}: the digest of {image} is not sha256:<64 hex digits>"));
            }
            if images.insert(image.to_owned(), digest.to_owned()).is_some() {
                return Err(format!("line {number}: {image} is listed twice"));
            }
        }
        Ok(Self(images))
    }

    /// `image@digest`. An image pinned already is kept as it is.
    pub fn pin(&self, image: &str) -> Result<String, String> {
        if image.contains('@') {
            return Ok(image.to_owned());
        }
        match self.0.get(image) {
            Some(digest) => Ok(format!("{image}@{digest}")),
            None => Err(format!("image {image} is not in images.lock")),
        }
    }
}

/// The transform for [`App::transform`](cdk8s_core::App::transform): every
/// string under an `image` key, at any depth, is pinned.
pub fn pin_images(lock: ImageLock) -> impl Fn(&mut ApiObject) -> Result<(), String> {
    move |object| {
        let mut value = Value::Object(std::mem::take(object.json_mut()));
        let result = walk(&mut value, &lock);
        if let Value::Object(map) = value {
            *object.json_mut() = map;
        }
        result
    }
}

fn walk(value: &mut Value, lock: &ImageLock) -> Result<(), String> {
    match value {
        Value::Object(map) => map.iter_mut().try_for_each(|(key, child)| match child {
            Value::String(image) if key == "image" => lock.pin(image).map(|pinned| *image = pinned),
            _ => walk(child, lock),
        }),
        Value::Array(items) => items.iter_mut().try_for_each(|item| walk(item, lock)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_lock_pins_known_images_and_refuses_the_others() {
        let lock = ImageLock::parse(&format!("# images\nnginx:1.29 {DIGEST}\n")).unwrap();
        assert_eq!(lock.pin("nginx:1.29").unwrap(), format!("nginx:1.29@{DIGEST}"));
        assert_eq!(lock.pin(&format!("nginx:1.29@{DIGEST}")).unwrap(), format!("nginx:1.29@{DIGEST}"));
        assert_eq!(lock.pin("nginx:1.30").unwrap_err(), "image nginx:1.30 is not in images.lock");
    }

    #[test]
    fn a_malformed_lock_is_refused_with_its_line() {
        assert_eq!(ImageLock::parse("nginx:1.29").unwrap_err(), "line 1: expected `<image> <digest>`");
        assert_eq!(
            ImageLock::parse("\nnginx:1.29 sha256:abc").unwrap_err(),
            "line 2: the digest of nginx:1.29 is not sha256:<64 hex digits>"
        );
        assert_eq!(ImageLock::parse(&format!("a {DIGEST}\na {DIGEST}")).unwrap_err(), "line 2: a is listed twice");
    }

    #[test]
    fn the_shop_lock_is_valid() {
        ImageLock::parse(crate::IMAGES_LOCK).unwrap();
    }
}
