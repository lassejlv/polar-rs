//! The client against a mock Polar API.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use polar::models::*;
use polar::{
    ActorInput, Environment, Error, MemoryEventQueue, MeteringError, Polar, PolarOptions,
    TrackEvent, metadata,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A sample document from the spec, from `tests/fixtures/samples.json`.
fn sample(rust_type: &str) -> Value {
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/samples.json")).unwrap();
    fixtures[rust_type][0]["json"].clone()
}

fn page(items: Vec<Value>, max_page: i64) -> Value {
    json!({ "items": items, "pagination": { "total_count": items.len(), "max_page": max_page } })
}

fn polar(server: &MockServer, options: PolarOptions) -> Polar {
    Polar::new(PolarOptions {
        access_token: "polar_oat_test".into(),
        base_url: Some(server.uri()),
        ..options
    })
}

#[tokio::test]
async fn sends_headers_and_encodes_queries_like_the_typescript_sdk() {
    let server = MockServer::start().await;
    let product = sample("Product");
    Mock::given(method("GET"))
        .and(path("/v1/products/"))
        .and(header("authorization", "Bearer polar_oat_test"))
        .and(header("polar-version", polar::API_VERSION))
        .and(header("polar-organization", "org_1"))
        .and(query_param("organization_id", "org_1"))
        .and(query_param("organization_id", "org_2"))
        .and(query_param("is_archived", "false"))
        .and(query_param("sorting", "-created_at"))
        .and(query_param("metadata[plan]", "pro"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(vec![product], 1)))
        .expect(1)
        .mount(&server)
        .await;

    let polar = polar(
        &server,
        PolarOptions {
            organization_id: Some("org_1".into()),
            ..Default::default()
        },
    );
    let mut metadata = MetadataQuery::new();
    metadata.insert("plan".into(), MetadataValue::from("pro").into());
    let products = polar
        .products
        .list(ProductsListQuery {
            organization_id: Some(vec!["org_1".to_string(), "org_2".to_string()].into()),
            is_archived: Some(false),
            sorting: Some(vec![ProductSortProperty::CreatedAtDesc]),
            metadata: Some(metadata),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(products.items.len(), 1);
    assert_eq!(products.pagination.max_page, 1);
}

#[tokio::test]
async fn encodes_path_parameters_and_overrides_request_options() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/customers/external/a%2Fb%20c/state"))
        .and(header("authorization", "Bearer polar_at_u_override"))
        .respond_with(ResponseTemplate::new(200).set_body_json(sample("CustomerState")))
        .expect(1)
        .mount(&server)
        .await;

    let polar = polar(&server, PolarOptions::default());
    let state = polar
        .customers
        .get_state_external("a/b c")
        .timeout(Duration::from_secs(60))
        .access_token("polar_at_u_override")
        .await
        .unwrap();
    assert!(matches!(
        state,
        CustomerState::Individual(_) | CustomerState::Team(_)
    ));
}

#[tokio::test]
async fn maps_error_responses() {
    let server = MockServer::start().await;
    Mock::given(path("/v1/products/missing"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"error": "ResourceNotFound", "detail": "Not found"})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/v1/products/invalid"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "error": "RequestValidationError",
            "detail": [{"type": "missing", "loc": ["body", "name"], "msg": "Field required", "input": {}}]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/v1/products/limited"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .mount(&server)
        .await;
    Mock::given(path("/v1/products/broken"))
        .respond_with(ResponseTemplate::new(502).set_body_string("bad gateway"))
        .mount(&server)
        .await;
    Mock::given(path("/v1/products/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(500)))
        .mount(&server)
        .await;

    let polar = polar(&server, PolarOptions::default());

    let error = polar.products.get("missing").await.unwrap_err();
    assert!(error.is_not_found());
    assert!(error.api_error().unwrap().is("ResourceNotFound"));
    assert_eq!(
        error.to_string(),
        "Polar API returned an error: 404 - Not found"
    );

    let error = polar.products.get("invalid").await.unwrap_err();
    let invalid = error.api_error().unwrap().validation_errors();
    assert_eq!(invalid[0].msg, "Field required");
    assert_eq!(invalid[0].loc, vec![json!("body"), json!("name")]);

    let error = polar.products.get("limited").await.unwrap_err();
    assert!(matches!(
        error,
        Error::RateLimit {
            retry_after: Some(7)
        }
    ));

    let error = polar.products.get("broken").await.unwrap_err();
    assert!(
        matches!(error, Error::Server { status: 502, ref message } if message == "bad gateway")
    );

    let error = polar
        .products
        .get("slow")
        .timeout(Duration::from_millis(50))
        .await
        .unwrap_err();
    assert!(error.is_timeout(), "{error:?}");
}

#[tokio::test]
async fn iter_list_walks_every_page() {
    let server = MockServer::start().await;
    let customer = sample("Customer");
    for (number, count) in [("1", 2), ("2", 1)] {
        Mock::given(method("GET"))
            .and(path("/v1/customers/"))
            .and(query_param("page", number))
            .and(query_param("limit", "2"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(page(vec![customer.clone(); count], 2)),
            )
            .expect(1)
            .mount(&server)
            .await;
    }

    let polar = polar(&server, PolarOptions::default());
    let customers = polar
        .customers
        .iter_list(CustomersListQuery {
            limit: Some(2),
            ..Default::default()
        })
        .try_collect()
        .await
        .unwrap();
    assert_eq!(customers.len(), 3);
    assert_eq!(customers[0].id(), customer["id"].as_str().unwrap());
}

#[tokio::test]
async fn sends_bodies_with_their_discriminator_and_handles_empty_responses() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/benefits/"))
        .and(body_partial_json(json!({"type": "custom", "description": "Priority support", "properties": {"note": "Email us"}})))
        .respond_with(ResponseTemplate::new(201).set_body_json(sample("Benefit")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/v1/customers/cus_1"))
        .and(query_param("anonymize", "true"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let polar = polar(&server, PolarOptions::default());
    let benefit = polar
        .benefits
        .create(BenefitCustomCreate {
            description: "Priority support".into(),
            properties: BenefitCustomCreateProperties {
                note: Some("Email us".into()),
            },
            metadata: Some(metadata! { "tier" => "gold" }),
            organization_id: None,
            visibility: None,
        })
        .await
        .unwrap();
    assert!(!benefit.id().is_empty());

    polar
        .customers
        .delete(
            "cus_1",
            CustomersDeleteQuery {
                anonymize: Some(true),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn track_batches_events_and_flush_waits_for_delivery() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/events/ingest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"inserted": 3})))
        .expect(1)
        .mount(&server)
        .await;

    let acked = Arc::new(Mutex::new(0));
    let counter = acked.clone();
    let polar = polar(
        &server,
        PolarOptions {
            event_queue: Some(MemoryEventQueue {
                batch_interval: Duration::from_secs(60),
                ..Default::default()
            }),
            on_event_ack: Some(Arc::new(move |events| {
                *counter.lock().unwrap() += events.len()
            })),
            ..Default::default()
        },
    );
    let actor = polar.actor(ActorInput::external_customer("customer_123").member("member_1"));
    for tokens in [1, 2, 3] {
        actor
            .track(TrackEvent {
                name: "api_request".into(),
                metadata: metadata! { "tokens" => tokens },
                ..Default::default()
            })
            .await
            .unwrap();
    }
    polar.flush().await.unwrap();
    assert_eq!(*acked.lock().unwrap(), 3);

    let requests: Vec<Request> = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let events = body["events"].as_array().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["external_customer_id"], "customer_123");
    assert_eq!(events[0]["external_member_id"], "member_1");
    assert_eq!(events[2]["metadata"]["tokens"], 3);
    assert!(events[0]["timestamp"].is_string() && events[0]["external_id"].is_string());

    polar.close().await.unwrap();
    let error = polar
        .track(TrackEvent {
            name: "late".into(),
            customer_id: Some("c".into()),
            ..Default::default()
        })
        .await;
    assert!(matches!(error, Err(Error::Metering(MeteringError::Closed))));
}

#[tokio::test]
async fn flush_reports_rejected_events() {
    let server = MockServer::start().await;
    Mock::given(path("/v1/events/ingest"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({"error": "BadRequest", "detail": "nope"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let polar = polar(&server, PolarOptions::default());
    polar
        .track(TrackEvent {
            name: "api_request".into(),
            customer_id: Some("cus_1".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    match polar.flush().await {
        Err(Error::Metering(MeteringError::Delivery(failures))) => {
            assert_eq!(failures[0].events[0].name, "api_request");
            assert!(failures[0].reason.contains("nope"));
        }
        other => panic!("expected a delivery error, got {other:?}"),
    }
    // Reported once: the next flush has nothing to report.
    polar.flush().await.unwrap();

    let invalid = polar
        .track(TrackEvent {
            name: "x".into(),
            ..Default::default()
        })
        .await;
    assert!(matches!(
        invalid,
        Err(Error::Metering(MeteringError::InvalidActor(_)))
    ));
}

#[tokio::test]
async fn meter_reads_one_customer_meter() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/customer-meters/"))
        .and(query_param("meter_id", "meter_1"))
        .and(query_param("external_customer_id", "customer_123"))
        .and(query_param("limit", "1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(page(vec![sample("CustomerMeter")], 1)),
        )
        .mount(&server)
        .await;

    let polar = polar(
        &server,
        PolarOptions {
            event_queue: None,
            ..Default::default()
        },
    );
    let meter = polar
        .actor(ActorInput::external_customer("customer_123"))
        .meter("meter_1")
        .await
        .unwrap();
    assert!(meter.is_some());
}

#[test]
fn defaults_match_the_typescript_sdk() {
    let options = PolarOptions::default();
    assert_eq!(options.environment, Environment::Production);
    assert_eq!(options.timeout, Duration::from_secs(5));
    assert_eq!(
        Environment::Sandbox.base_url(),
        "https://sandbox-api.polar.sh"
    );
    assert!(
        !format!(
            "{:?}",
            PolarOptions {
                access_token: "secret".into(),
                ..options
            }
        )
        .contains("secret")
    );
}

#[tokio::test]
async fn patch_fields_can_be_left_out_cleared_or_set() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path("/v1/checkouts/co_1"))
        .and(wiremock::matchers::body_json(
            json!({"customer_name": "Ada", "discount_id": null}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(sample("Checkout")))
        .expect(1)
        .mount(&server)
        .await;

    let polar = polar(&server, PolarOptions::default());
    polar
        .checkouts
        .update(
            "co_1",
            CheckoutUpdate {
                customer_name: "Ada".into(),
                discount_id: polar::Patch::Null,
                ..Default::default()
            },
        )
        .await
        .unwrap();
}
