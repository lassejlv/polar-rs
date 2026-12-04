//! Verify, parse and handle the webhooks Polar sends.
//!
//! [`Webhooks`] is the quickest way in, like the `Webhooks` helper of Polar's JS
//! framework adapters: give it your secret and a handler per event type.
//!
//! ```no_run
//! use polar::webhooks::Webhooks;
//!
//! let webhooks = Webhooks::new(std::env::var("POLAR_WEBHOOK_SECRET").unwrap())
//!     .on_order_paid(|event| async move {
//!         println!("order {} paid", event.data.id);
//!     })
//!     .on_subscription_canceled(|event| async move {
//!         println!("subscription {} canceled", event.data.id);
//!     });
//! # let _ = webhooks;
//! ```
//!
//! With the `axum` feature, a [`Webhooks`] is an axum handler:
//! `Router::new().route("/polar/webhooks", post(webhooks))`. In any other framework, pass
//! the raw body and headers to [`Webhooks::handle`].
//!
//! To verify and parse a webhook yourself, use [`validate_event`]:
//!
//! ```no_run
//! use polar::models::WebhookPayload;
//! use polar::webhooks::{self, WebhookError};
//!
//! fn handle(body: &[u8], headers: &http::HeaderMap, secret: &str) -> u16 {
//!     match webhooks::validate_event(body, headers, secret) {
//!         Ok(WebhookPayload::OrderCreated(event)) => {
//!             println!("order {}", event.data.id);
//!             200
//!         }
//!         Ok(_) => 200,
//!         Err(error) => error.status(),
//!     }
//! }
//! ```
//!
//! Pass the raw body: the signature is checked against the exact bytes Polar sent, before
//! the body is parsed.

mod events;
mod handler;

pub use handler::{BoxError, HandlerResult, Webhooks};

use std::collections::{BTreeMap, HashMap};

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::models::WebhookPayload;

/// How far a webhook's timestamp may be from now.
const TOLERANCE_SECONDS: f64 = 300.0;

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Why a webhook was rejected, like the `PolarWebhook*Error` classes in the TypeScript SDK.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WebhookError {
    /// The signature is missing, invalid or too old. Answer 403. (`PolarWebhookVerificationError`)
    #[error("invalid webhook signature: {0}")]
    Verification(&'static str),
    /// The event type isn't known to this version of the SDK. (`PolarWebhookUnknownTypeError`)
    #[error("unknown webhook event type: {0:?}")]
    UnknownType(Option<String>),
    /// The body is not a valid payload for its event type. (`PolarWebhookError`)
    #[error("invalid webhook payload: {0}")]
    InvalidPayload(#[from] serde_json::Error),
    /// One of your [`Webhooks`] handlers failed. Polar retries the delivery.
    #[error("webhook handler failed: {0}")]
    Handler(BoxError),
}

impl WebhookError {
    /// The HTTP status to answer Polar with: 403 for a bad signature, 400 for a bad
    /// payload and 500 when a handler failed, so Polar retries it.
    pub fn status(&self) -> u16 {
        match self {
            Self::Verification(_) => 403,
            Self::UnknownType(_) | Self::InvalidPayload(_) => 400,
            Self::Handler(_) => 500,
        }
    }
}

/// Checks that a webhook was sent by Polar and parses it into a typed event.
///
/// `body` is the raw request body, `headers` the request headers (anything that
/// implements [`WebhookHeaders`], such as [`http::HeaderMap`] or
/// `[("webhook-id", ..), ("webhook-timestamp", ..), ("webhook-signature", ..)]`), and
/// `secret` your endpoint's signing secret.
///
/// Both of Polar's key formats are accepted: the UTF-8 bytes of the whole secret, and
/// the Standard Webhooks key (the base64 after `whsec_`).
pub fn validate_event(
    body: impl AsRef<[u8]>,
    headers: &(impl WebhookHeaders + ?Sized),
    secret: &str,
) -> Result<WebhookPayload, WebhookError> {
    let body = body.as_ref();
    verify_signature(body, headers, secret)?;
    let value: serde_json::Value = serde_json::from_slice(body)?;
    let event_type = value.get("type").and_then(serde_json::Value::as_str);
    if !event_type.is_some_and(|t| WebhookPayload::EVENT_TYPES.contains(&t)) {
        return Err(WebhookError::UnknownType(event_type.map(str::to_owned)));
    }
    Ok(serde_json::from_value(value)?)
}

/// Checks a webhook's signature without parsing it.
pub fn verify_signature(
    body: &[u8],
    headers: &(impl WebhookHeaders + ?Sized),
    secret: &str,
) -> Result<(), WebhookError> {
    verify_signature_at(
        body,
        headers,
        secret,
        chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
    )
}

fn verify_signature_at(
    body: &[u8],
    headers: &(impl WebhookHeaders + ?Sized),
    secret: &str,
    now: f64,
) -> Result<(), WebhookError> {
    if secret.is_empty() {
        return Err(WebhookError::Verification("secret can't be empty"));
    }
    let (Some(id), Some(timestamp), Some(signatures)) = (
        headers.header("webhook-id").filter(|v| !v.is_empty()),
        headers
            .header("webhook-timestamp")
            .filter(|v| !v.is_empty()),
        headers
            .header("webhook-signature")
            .filter(|v| !v.is_empty()),
    ) else {
        return Err(WebhookError::Verification("missing required headers"));
    };
    let timestamp: f64 = timestamp
        .trim()
        .parse()
        .ok()
        .filter(|t: &f64| t.is_finite())
        .ok_or(WebhookError::Verification("invalid signature headers"))?;
    if timestamp < now - TOLERANCE_SECONDS {
        return Err(WebhookError::Verification("message timestamp too old"));
    }
    if timestamp > now + TOLERANCE_SECONDS {
        return Err(WebhookError::Verification("message timestamp too new"));
    }

    let mut signed = format!("{id}.{}.", timestamp.floor() as i64).into_bytes();
    signed.extend_from_slice(body);

    let mut keys = vec![secret.as_bytes().to_vec()];
    let remainder = secret.strip_prefix("whsec_").unwrap_or(secret);
    if let Ok(decoded) = BASE64.decode(remainder)
        && !decoded.is_empty()
        && decoded != secret.as_bytes()
    {
        keys.push(decoded);
    }

    for versioned in signatures.split(' ') {
        let Some(("v1", signature)) = versioned.split_once(',') else {
            continue;
        };
        let Ok(signature) = BASE64.decode(signature) else {
            continue;
        };
        for key in &keys {
            let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
                continue;
            };
            mac.update(&signed);
            if mac.verify_slice(&signature).is_ok() {
                return Ok(());
            }
        }
    }
    Err(WebhookError::Verification("no matching signature found"))
}

/// Request headers to read the `webhook-*` headers from. Names are matched without case.
pub trait WebhookHeaders {
    /// The value of a header.
    fn header(&self, name: &str) -> Option<&str>;
}

impl WebhookHeaders for http::HeaderMap {
    fn header(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(|value| value.to_str().ok())
    }
}

fn find<'a, K: AsRef<str> + 'a, V: AsRef<str> + 'a>(
    pairs: impl IntoIterator<Item = (&'a K, &'a V)>,
    name: &str,
) -> Option<&'a str> {
    pairs
        .into_iter()
        .find(|(key, _)| key.as_ref().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_ref())
}

impl<K: AsRef<str>, V: AsRef<str>, S> WebhookHeaders for HashMap<K, V, S> {
    fn header(&self, name: &str) -> Option<&str> {
        find(self.iter(), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for BTreeMap<K, V> {
    fn header(&self, name: &str) -> Option<&str> {
        find(self.iter(), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for [(K, V)] {
    fn header(&self, name: &str) -> Option<&str> {
        find(self.iter().map(|(k, v)| (k, v)), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>, const N: usize> WebhookHeaders for [(K, V); N] {
    fn header(&self, name: &str) -> Option<&str> {
        self.as_slice().header(name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for Vec<(K, V)> {
    fn header(&self, name: &str) -> Option<&str> {
        self.as_slice().header(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(key: &[u8], id: &str, timestamp: i64, body: &str) -> String {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap();
        mac.update(format!("{id}.{timestamp}.{body}").as_bytes());
        format!("v1,{}", BASE64.encode(mac.finalize().into_bytes()))
    }

    #[test]
    fn accepts_both_key_formats() {
        let secret = format!("whsec_{}", BASE64.encode(b"0123456789abcdef"));
        let body = r#"{"type":"unknown.event"}"#;
        let now = 1_700_000_000;
        for key in [secret.as_bytes().to_vec(), b"0123456789abcdef".to_vec()] {
            let headers = [
                ("webhook-id", "msg_1".to_string()),
                ("Webhook-Timestamp", now.to_string()),
                (
                    "webhook-signature",
                    format!("v1,bad {}", sign(&key, "msg_1", now, body)),
                ),
            ];
            verify_signature_at(body.as_bytes(), &headers, &secret, now as f64).unwrap();
        }
    }

    #[test]
    fn rejects_bad_signatures_and_old_timestamps() {
        let body = "{}";
        let headers = [
            ("webhook-id", "msg_1".to_string()),
            ("webhook-timestamp", "1700000000".to_string()),
            (
                "webhook-signature",
                sign(b"other", "msg_1", 1_700_000_000, body),
            ),
        ];
        let err =
            verify_signature_at(body.as_bytes(), &headers, "secret", 1_700_000_000.0).unwrap_err();
        assert!(matches!(
            err,
            WebhookError::Verification("no matching signature found")
        ));
        let err =
            verify_signature_at(body.as_bytes(), &headers, "secret", 1_700_001_000.0).unwrap_err();
        assert!(matches!(
            err,
            WebhookError::Verification("message timestamp too old")
        ));
    }
}
