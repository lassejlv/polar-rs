//! Webhooks signed like Polar signs them.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use polar::models::WebhookPayload;
use polar::webhooks::{WebhookError, validate_event};
use serde_json::Value;
use sha2::Sha256;
use std::sync::OnceLock;

const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";

fn signed(body: &str) -> [(&'static str, String); 3] {
    let timestamp = chrono::Utc::now().timestamp();
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(format!("msg_1.{timestamp}.{body}").as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    [
        ("webhook-id", "msg_1".into()),
        ("webhook-timestamp", timestamp.to_string()),
        ("webhook-signature", format!("v1,{signature}")),
    ]
}

fn payload(event: &str) -> String {
    static FIXTURES: OnceLock<Value> = OnceLock::new();
    let fixtures = FIXTURES
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/samples.json")).unwrap());
    let case = fixtures["WebhookPayload"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["json"]["type"] == event)
        .unwrap();
    case["json"].to_string()
}

#[test]
fn parses_every_event_type_into_its_variant() {
    for event in WebhookPayload::EVENT_TYPES {
        let body = payload(event);
        let parsed = validate_event(&body, &signed(&body), SECRET).unwrap();
        assert_eq!(parsed.event_type(), *event);
    }
}

#[test]
fn order_created_carries_the_order() {
    let body = payload("order.created");
    match validate_event(body.as_bytes(), &signed(&body), SECRET).unwrap() {
        WebhookPayload::OrderCreated(event) => assert!(!event.data.id.is_empty()),
        other => panic!("expected order.created, got {}", other.event_type()),
    }
}

#[test]
fn rejects_tampered_bodies_and_unknown_types() {
    let body = payload("order.paid");
    let headers = signed(&body);
    let tampered = body.replacen("order.paid", "order.created", 1);
    assert!(matches!(
        validate_event(&tampered, &headers, SECRET),
        Err(WebhookError::Verification(_))
    ));

    let unknown = r#"{"type":"something.new","data":{}}"#;
    match validate_event(unknown, &signed(unknown), SECRET) {
        Err(WebhookError::UnknownType(Some(kind))) => assert_eq!(kind, "something.new"),
        other => panic!("expected an unknown type error, got {other:?}"),
    }
}
