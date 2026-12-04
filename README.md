# Polar Rust SDK

A Rust client for the [Polar API](https://polar.sh/docs/api-reference) with the same shape as the
official TypeScript SDK, `@polar-sh/sdk`: the same resources, the same method names in
`snake_case`, and the same snake_case models. It covers every endpoint of API version `2026-10`,
webhook verification and usage tracking.

The crate isn't on crates.io. Add it from GitHub:

```toml
[dependencies]
polar = { git = "https://github.com/lassejlv/polar-rs" }
tokio = { version = "1", features = ["full"] }
```

```rust
use polar::{Polar, PolarOptions};

#[tokio::main]
async fn main() -> polar::Result<()> {
    let polar = Polar::new(PolarOptions {
        access_token: "polar_oat_xxx".into(),
        ..Default::default()
    });

    let customer_state = polar.customers.get_state_external("customer_external_id").await?;
    println!("{customer_state:?}");
    Ok(())
}
```

## From TypeScript to Rust

| TypeScript                                              | Rust                                                                 |
| ------------------------------------------------------- | -------------------------------------------------------------------- |
| `createPolar({ accessToken })`                          | `Polar::new(PolarOptions { access_token, ..Default::default() })`    |
| `environment: "sandbox"`                                | `environment: Environment::Sandbox`                                  |
| `polar.products.get(id)`                                | `polar.products.get(id).await?`                                      |
| `polar.products.list({ is_archived: false })`           | `polar.products.list(ProductsListQuery { is_archived: Some(false), ..Default::default() })` |
| `polar.products.list()`                                 | `polar.products.list(None)`                                          |
| `polar.products.iterList()`                             | `polar.products.iter_list(None)`                                     |
| `polar.products.update(id, { name: "Pro" })`            | `polar.products.update(id, ProductUpdate { name: Some("Pro".into()), ..Default::default() })` |
| `polar.customerPortal.subscriptions.list()`             | `polar.customer_portal.subscriptions.list(None)`                     |
| `polar.customers.get(id, { timeout: 60 })`              | `polar.customers.get(id).timeout(Duration::from_secs(60))`           |
| `polar.customers.get(id, { accessToken })`              | `polar.customers.get(id).access_token(token)`                        |
| `webhooks.validateEvent(body, headers, secret)`         | `webhooks::validate_event(body, &headers, secret)`                   |
| `polar.track({ name, external_customer_id })`           | `polar.track(TrackEvent { name, external_customer_id, ..Default::default() })` |
| `polar.actor({ external_customer_id: "c_1" })`          | `polar.actor(ActorInput::external_customer("c_1"))`                  |

Request bodies are named after the schema in Polar's API reference (`ProductCreate`,
`CheckoutUpdate`) and query parameters after their method (`ProductsListQuery`). Everything is in
`polar::models`.

Where a body can be one of several shapes, pass the shape you mean: `polar.benefits.create(BenefitCustomCreate { .. })`.
Responses with several shapes are enums you match on; fields every shape has are also methods,
so `customer.id()` works for individual and team customers alike.

## Pagination

```rust
// One page.
let page = polar.orders.list(None).await?;
println!("{} orders", page.pagination.total_count);

// Every item, fetching pages as needed.
let mut orders = polar.orders.iter_list(None);
while let Some(order) = orders.try_next().await? {
    println!("{}", order.id);
}
```

`iter_*` returns a `Paginator`, which is also a `futures::Stream`.

## Errors

```rust
match polar.products.get("product_id").await {
    Ok(product) => println!("{}", product.name),
    Err(error) if error.is_not_found() => println!("no such product"),
    Err(polar::Error::RateLimit { retry_after }) => println!("retry in {retry_after:?} s"),
    Err(error) => return Err(error),
}
```

`Error::Api` carries Polar's error type (`ResourceNotFound`, `NotPermitted`, ...) and, for 422
responses, the invalid fields through `validation_errors()`.

## Webhooks

Verify the signature against the raw body, then match on the event:

```rust
use polar::models::WebhookPayload;
use polar::webhooks::{self, WebhookError};

async fn polar_webhook(headers: http::HeaderMap, body: bytes::Bytes) -> http::StatusCode {
    let secret = std::env::var("POLAR_WEBHOOK_SECRET").unwrap();
    match webhooks::validate_event(&body, &headers, &secret) {
        Ok(WebhookPayload::OrderPaid(event)) => {
            println!("order {} paid", event.data.id);
            http::StatusCode::OK
        }
        Ok(_) => http::StatusCode::OK,
        Err(WebhookError::Verification(_)) => http::StatusCode::FORBIDDEN,
        Err(_) => http::StatusCode::BAD_REQUEST,
    }
}
```

Headers can be an `http::HeaderMap` (axum, hyper, reqwest), a `HashMap` or an array of pairs.

## Usage events

```rust
use polar::{ActorInput, TrackEvent, metadata};

let actor = polar.actor(ActorInput::external_customer("customer_123"));
actor
    .track(TrackEvent { name: "api_request".into(), metadata: metadata! { "tokens" => 42 }, ..Default::default() })
    .await?;
let usage = actor.meter("meter_uuid").await?;
```

Events go to an in-memory queue that sends them in batches (100 events or one second) and retries
network errors, server errors and rate limits. In a serverless handler, `polar.flush().await?`
before returning. In a long-running server, `polar.close().await?` on shutdown. Set
`event_queue: None` to turn the queue off, or tune it with `MemoryEventQueue`.

The TypeScript SDK's Redis queue and Outpost local meter reads are not part of this crate.

## Where things are

```text
src/
  lib.rs           crate docs and exports
  client.rs        Polar, PolarOptions, Environment
  request.rs       Request (request options, sending) and Paginator
  error.rs         Error and ApiError
  webhooks.rs      validate_event and signature checks
  metering.rs      track, meter, actor, flush and close
  types.rs         Metadata, MetadataValue, OneOrMany
  pagination.rs    ListResource and Pagination
  models/          generated: every API type, one file per area (products.rs, orders.rs, ...)
  resources/       generated: one file per resource, one method per endpoint
codegen/
  openapi.json     the Polar OpenAPI spec the code is generated from
  generate.py      writes src/models and src/resources
  fixtures.py      writes the round-trip test samples
tests/             mock-server tests, webhook tests and a round trip of every model
examples/          quickstart.rs, usage.rs
```

## Updating to a new API version

`src/models` and `src/resources` are generated from Polar's OpenAPI spec. To update them:

```sh
curl -sSL https://api.polar.sh/openapi.json -o codegen/openapi.json
python3 codegen/generate.py
python3 codegen/fixtures.py
cargo fmt && cargo test
```

Then update `API_VERSION` in `src/client.rs`. If Polar adds a top-level resource, add its field to
`Polar` in the same file; the generator prints the list of resources.
