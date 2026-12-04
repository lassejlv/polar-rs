//! Every model survives a JSON round trip.
//!
//! `tests/fixtures/samples.json` holds sample documents for every request body, response and
//! webhook payload in the spec, one per union variant (see `codegen/fixtures.py`).

#[path = "fixtures/types.rs"]
mod fixture_types;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn roundtrip<T: DeserializeOwned + Serialize>(json: &Value) -> Result<Value, String> {
    let parsed: T = serde_json::from_value(json.clone()).map_err(|e| format!("parse: {e}"))?;
    serde_json::to_value(&parsed).map_err(|e| format!("serialize: {e}"))
}

/// Numbers compare as numbers: `1` and `1.0` are the same value.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
        }
        (Value::String(a), Value::String(b)) => a == b || same_time(a, b),
        _ => a == b,
    }
}

fn same_time(a: &str, b: &str) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[test]
fn every_fixture_round_trips() {
    let fixtures: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("fixtures/samples.json")).expect("fixtures.json");
    let mut failures = Vec::new();
    let mut count = 0;
    for (name, check) in fixture_types::checks() {
        for case in fixtures[name].as_array().unwrap() {
            count += 1;
            let label = case["label"].as_str().unwrap();
            let json = &case["json"];
            match check(json) {
                Ok(back) if same(json, &back) => {}
                Ok(back) => failures.push(format!(
                    "{name} ({label}): changed\n  in:  {json}\n  out: {back}"
                )),
                Err(error) => failures.push(format!("{name} ({label}): {error}")),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {count} fixtures failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
