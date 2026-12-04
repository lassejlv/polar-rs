//! Helpers the generated models use to deserialize unions.

use serde::de::{DeserializeOwned, Error};
use serde_json::Value;

/// Deserializes `value` as one variant of a union.
pub(crate) fn variant<T, U, E>(value: Value, wrap: fn(T) -> U) -> Result<U, E>
where
    T: DeserializeOwned,
    E: Error,
{
    serde_json::from_value(value).map(wrap).map_err(E::custom)
}

/// The error for a value that matches no variant of a union.
pub(crate) fn no_variant<E: Error>(union: &str, value: &Value, pointer: &str) -> E {
    if pointer.is_empty() {
        return E::custom(format!("data did not match any variant of {union}"));
    }
    match value.pointer(pointer) {
        Some(found) => E::custom(format!("unknown `{}` {found} for {union}", &pointer[1..])),
        None => E::custom(format!("missing `{}` for {union}", &pointer[1..])),
    }
}
