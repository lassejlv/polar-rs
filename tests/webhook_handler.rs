//! `Webhooks`: dispatching deliveries to handlers.

use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use polar::webhooks::{WebhookError, Webhooks};
use serde_json::Value;
use sha2::Sha256;

const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";

fn signed(body: &str) -> Vec<(&'static str, String)> {
    let timestamp = chrono::Utc::now().timestamp();
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(format!("msg_1.{timestamp}.{body}").as_bytes());
    vec![
        ("webhook-id", "msg_1".into()),
        ("webhook-timestamp", timestamp.to_string()),
        (
            "webhook-signature",
            format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes())),
        ),
    ]
}

fn payload(event: &str) -> String {
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/samples.json")).unwrap();
    fixtures["WebhookPayload"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["json"]["type"] == event)
        .unwrap()["json"]
        .to_string()
}

#[tokio::test]
async fn calls_the_event_handler_and_on_payload() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (a, b) = (seen.clone(), seen.clone());
    let webhooks = Webhooks::new(SECRET)
        .on_payload(move |payload| {
            let seen = a.clone();
            async move {
                seen.lock()
                    .unwrap()
                    .push(format!("payload {}", payload.event_type()))
            }
        })
        .on_order_paid(move |event| {
            let seen = b.clone();
            async move {
                seen.lock()
                    .unwrap()
                    .push(format!("order {}", event.data.id))
            }
        });

    let body = payload("order.paid");
    webhooks.handle(&body, &signed(&body)).await.unwrap();
    let id = serde_json::from_str::<Value>(&body).unwrap()["data"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut seen = seen.lock().unwrap().clone();
    seen.sort();
    assert_eq!(
        seen,
        vec![format!("order {id}"), "payload order.paid".to_string()]
    );
}

#[tokio::test]
async fn answers_with_the_status_polar_expects() {
    let errors = Arc::new(Mutex::new(0));
    let counter = errors.clone();
    let webhooks = Webhooks::new(SECRET)
        .on_refund_created(|_| async { Err::<(), _>("database is down") })
        .on_error(move |_| *counter.lock().unwrap() += 1);

    // A handler error makes Polar retry.
    let body = payload("refund.created");
    let error = webhooks.handle(&body, &signed(&body)).await.unwrap_err();
    assert!(matches!(error, WebhookError::Handler(_)));
    assert_eq!(error.status(), 500);

    // Events without a handler, and event types newer than the SDK, are acknowledged.
    let body = payload("order.created");
    webhooks.handle(&body, &signed(&body)).await.unwrap();
    let body = r#"{"type":"something.new","data":{}}"#;
    webhooks.handle(body, &signed(body)).await.unwrap();

    // A bad signature is rejected.
    let error = webhooks
        .handle(r#"{"type":"order.paid"}"#, &signed("{}"))
        .await
        .unwrap_err();
    assert_eq!(error.status(), 403);
    assert_eq!(*errors.lock().unwrap(), 2);
}

#[cfg(feature = "axum")]
#[tokio::test]
async fn works_as_an_axum_handler() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::post;
    use tower::ServiceExt;

    let paid = Arc::new(Mutex::new(false));
    let flag = paid.clone();
    let app: Router = Router::new().route(
        "/polar/webhooks",
        post(Webhooks::new(SECRET).on_order_paid(move |_| {
            let flag = flag.clone();
            async move { *flag.lock().unwrap() = true }
        })),
    );

    let body = payload("order.paid");
    let mut request = Request::post("/polar/webhooks");
    for (name, value) in signed(&body) {
        request = request.header(name, value);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(*paid.lock().unwrap());

    let forged = Request::post("/polar/webhooks")
        .body(Body::from("{}"))
        .unwrap();
    let response = app.oneshot(forged).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
