//! Small types used across the models.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Key-value data you attach to Polar objects, like `metadata` on products and customers.
///
/// Build one with the [`metadata!`](crate::metadata) macro:
///
/// ```
/// let metadata: polar::Metadata = polar::metadata! { "plan" => "pro", "seats" => 5 };
/// ```
pub type Metadata = BTreeMap<String, MetadataValue>;

/// Filter list endpoints by metadata, like `metadata[plan]=pro`.
///
/// ```
/// use polar::{MetadataQuery, OneOrMany};
///
/// let mut query = MetadataQuery::new();
/// query.insert("plan".into(), OneOrMany::Many(vec!["pro".into(), "team".into()]));
/// ```
pub type MetadataQuery = BTreeMap<String, OneOrMany<MetadataValue>>;

/// A metadata value: a string, an integer, a number or a boolean.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetadataValue {
    /// `true` or `false`.
    Boolean(bool),
    /// A whole number.
    Integer(i64),
    /// A decimal number.
    Number(f64),
    /// A string.
    String(String),
}

impl MetadataValue {
    /// The value if it is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// The value if it is an integer.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    /// The value as a number, if it is an integer or a number.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Integer(value) => Some(*value as f64),
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }

    /// The value if it is a boolean.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(value) => Some(*value),
            _ => None,
        }
    }
}

impl std::fmt::Display for MetadataValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Boolean(value) => value.fmt(f),
            Self::Integer(value) => value.fmt(f),
            Self::Number(value) => value.fmt(f),
            Self::String(value) => value.fmt(f),
        }
    }
}

macro_rules! metadata_from {
    ($variant:ident: $($ty:ty),*) => {$(
        impl From<$ty> for MetadataValue {
            fn from(value: $ty) -> Self {
                Self::$variant(value.into())
            }
        }
    )*};
}
metadata_from!(Boolean: bool);
metadata_from!(Integer: i8, i16, i32, i64, u8, u16, u32);
metadata_from!(Number: f32, f64);
metadata_from!(String: String, &str, &String, Box<str>);

/// One value or a list of values, for filters that take either, like `organization_id`.
///
/// Convert from a single value or a `Vec`:
///
/// ```
/// use polar::OneOrMany;
///
/// let one: OneOrMany<String> = "org_1".into();
/// let many: OneOrMany<String> = vec!["org_1".to_string(), "org_2".to_string()].into();
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    /// A single value.
    One(T),
    /// A list of values.
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    /// The values as a list.
    pub fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(values) => values,
        }
    }
}

impl<T> From<T> for OneOrMany<T> {
    fn from(value: T) -> Self {
        Self::One(value)
    }
}

impl<T> From<Vec<T>> for OneOrMany<T> {
    fn from(values: Vec<T>) -> Self {
        Self::Many(values)
    }
}

impl From<&str> for OneOrMany<String> {
    fn from(value: &str) -> Self {
        Self::One(value.to_owned())
    }
}

impl From<&[&str]> for OneOrMany<String> {
    fn from(values: &[&str]) -> Self {
        Self::Many(values.iter().map(|v| (*v).to_owned()).collect())
    }
}

impl<const N: usize> From<[&str; N]> for OneOrMany<String> {
    fn from(values: [&str; N]) -> Self {
        Self::Many(values.iter().map(|v| (*v).to_owned()).collect())
    }
}

/// Builds a [`Metadata`] map, or any map whose values convert from the given ones.
///
/// ```
/// let metadata: polar::Metadata = polar::metadata! {
///     "plan" => "pro",
///     "seats" => 5,
///     "trial" => false,
/// };
/// assert_eq!(metadata["seats"], polar::MetadataValue::Integer(5));
/// ```
#[macro_export]
macro_rules! metadata {
    () => { ::std::iter::empty().collect() };
    ($($key:expr => $value:expr),+ $(,)?) => {
        [$((::std::string::String::from($key), ::std::convert::Into::into($value))),+]
            .into_iter()
            .collect()
    };
}

/// A field of an update request that can be left alone, cleared or set.
///
/// Update bodies like `ProductUpdate` and `CheckoutUpdate` use it for fields that can be
/// cleared, the way the TypeScript SDK tells `undefined` from `null`:
///
/// ```
/// use polar::Patch;
/// use polar::models::CheckoutUpdate;
///
/// let update = CheckoutUpdate {
///     customer_name: "Ada Lovelace".into(), // set
///     discount_id: Patch::Null,             // clear: sends `"discount_id": null`
///     ..Default::default()                  // everything else: left out
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum Patch<T> {
    /// Leave the field as it is: it isn't sent.
    #[default]
    Unset,
    /// Clear the field: it is sent as `null`.
    Null,
    /// Set the field to this value.
    Set(T),
}

impl<T> Patch<T> {
    /// Whether the field is left out of the request.
    pub fn is_unset(&self) -> bool {
        matches!(self, Self::Unset)
    }

    /// The value, if one is set.
    pub fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Set(value) => Some(value),
            _ => None,
        }
    }

    /// `Some` sets the value and `None` clears it.
    pub fn or_null(value: Option<T>) -> Self {
        value.map_or(Self::Null, Self::Set)
    }
}

impl<T> From<T> for Patch<T> {
    fn from(value: T) -> Self {
        Self::Set(value)
    }
}

impl From<&str> for Patch<String> {
    fn from(value: &str) -> Self {
        Self::Set(value.to_owned())
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Set(value) => value.serialize(serializer),
            Self::Unset | Self::Null => serializer.serialize_none(),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(Self::or_null)
    }
}
