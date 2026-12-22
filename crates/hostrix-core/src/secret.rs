//! A value that must not appear in logs: [`Secret`] prints `[redacted]`.
//!
//! ```
//! use hostrix_core::secret::Secret;
//!
//! let token = Secret::new(String::from("ghs_abc"));
//! assert_eq!(format!("{token:?}"), "[redacted]");
//! assert_eq!(token.expose(), "ghs_abc");
//! ```

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::id::AppId;

/// A value hidden from `Debug` and `Display`; read it with [`Secret::expose`].
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wraps a value.
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// The value itself: call this only where it is really used.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Secret<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Secret)
    }
}

/// Written as `[redacted]`: a secret never leaves through serialization by accident.
impl<T> Serialize for Secret<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("[redacted]")
    }
}

/// Values shorter than this are not hidden: they would hide too much.
pub const MIN_MASKED: usize = 4;
/// How many values are remembered for one application: the newest.
pub const MASKS_KEPT: usize = 256;
/// What a hidden value is replaced by.
pub const MASK: &str = "***";

/// The values the lines of each application must never show: those of the
/// secrets its instances were given, replaced by `***` wherever they are
/// written. Kept in memory only.
#[derive(Clone, Default)]
pub struct Masks(Arc<RwLock<HashMap<AppId, Vec<String>>>>);

/// Never a value.
impl fmt::Debug for Masks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Masks([redacted])")
    }
}

impl Masks {
    /// Hides `values` in the lines of `app` from now on, with those hidden
    /// already: an instance started before a rotation still prints the
    /// value it holds. Each line of a value of several lines (a key) is
    /// hidden by itself.
    pub fn add(&self, app: AppId, values: impl IntoIterator<Item = String>) {
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let known = all.entry(app).or_default();
        for value in values {
            for part in value.lines().map(str::trim) {
                if part.len() >= MIN_MASKED && !known.iter().any(|k| k == part) {
                    known.push(part.to_owned());
                }
            }
        }
        let extra = known.len().saturating_sub(MASKS_KEPT);
        known.drain(..extra);
    }

    /// Forgets what was hidden for `app`.
    pub fn forget(&self, app: AppId) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&app);
    }

    /// `line`, the values hidden for `app` replaced by `***`.
    pub fn mask<'a>(&self, app: AppId, line: &'a str) -> Cow<'a, str> {
        let all = self.0.read().unwrap_or_else(PoisonError::into_inner);
        let Some(known) = all.get(&app) else {
            return Cow::Borrowed(line);
        };
        // The longest first: a value that holds another is hidden whole.
        let mut found: Vec<&String> = known.iter().filter(|v| line.contains(*v)).collect();
        if found.is_empty() {
            return Cow::Borrowed(line);
        }
        found.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let mut masked = line.to_owned();
        for value in found {
            masked = masked.replace(value.as_str(), MASK);
        }
        Cow::Owned(masked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_given_to_an_application_are_hidden_in_its_lines() {
        let masks = Masks::default();
        let (shop, blog) = (AppId::new(), AppId::new());
        assert_eq!(masks.mask(shop, "token=tok-0001"), "token=tok-0001");
        masks.add(shop, ["tok-0001".to_owned(), "tok-0001-longer".to_owned()]);
        masks.add(shop, ["abc".to_owned(), String::new()]);
        assert_eq!(
            masks.mask(shop, "a=tok-0001 b=tok-0001-longer"),
            "a=*** b=***"
        );
        assert_eq!(
            masks.mask(shop, "abc is too short to hide"),
            "abc is too short to hide"
        );
        assert!(matches!(masks.mask(shop, "nothing here"), Cow::Borrowed(_)));
        // Each application has its own.
        assert_eq!(masks.mask(blog, "tok-0001"), "tok-0001");
        // A key of several lines: each of its lines is hidden.
        masks.add(
            shop,
            ["-----BEGIN KEY-----\nMIIBVgIBADANBg\n-----END KEY-----".to_owned()],
        );
        assert_eq!(masks.mask(shop, "key: MIIBVgIBADANBg"), "key: ***");
        // After a rotation, the value before is still hidden.
        masks.add(shop, ["tok-0002".to_owned()]);
        assert_eq!(masks.mask(shop, "tok-0001 then tok-0002"), "*** then ***");
        // Nothing shows when printed.
        assert!(!format!("{masks:?}").contains("tok-"));
        masks.forget(shop);
        assert_eq!(masks.mask(shop, "tok-0002"), "tok-0002");
        // The newest are kept.
        masks.add(shop, (0..MASKS_KEPT + 10).map(|i| format!("value-{i:04}")));
        assert_eq!(masks.mask(shop, "value-0000"), "value-0000");
        assert_eq!(masks.mask(shop, "value-0010 value-0265"), "*** ***");
    }

    #[test]
    fn never_printed_nor_serialized() {
        let s: Secret<String> = serde_json::from_str("\"hunter2\"").unwrap();
        assert_eq!(s.expose(), "hunter2");
        assert_eq!(s.to_string(), "[redacted]");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"[redacted]\"");
    }
}
