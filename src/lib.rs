//! Rust SDK for the [Polar API](https://polar.sh/docs/api-reference).
//!
//! It has the same shape as the official TypeScript SDK (`@polar-sh/sdk`): the same
//! resources, the same method names in `snake_case`, and the same snake_case models, so
//! Polar's docs and examples translate line by line.
//!
//! ```no_run
//! use polar::{Polar, PolarOptions};
//!
//! # async fn run() -> polar::Result<()> {
//! let polar = Polar::new(PolarOptions {
//!     access_token: "polar_oat_xxx".into(),
//!     ..Default::default()
//! });
//!
//! let customer_state = polar.customers.get_state_external("customer_external_id").await?;
//! println!("{customer_state:?}");
//! # Ok(())
//! # }
//! ```
//!
//! | TypeScript                                          | Rust                                                     |
//! | --------------------------------------------------- | -------------------------------------------------------- |
//! | `createPolar({ accessToken, environment })`         | `Polar::new(PolarOptions { access_token, environment, .. })` |
//! | `polar.products.list({ is_archived: false })`       | `polar.products.list(ProductsListQuery { is_archived: Some(false), ..Default::default() })` |
//! | `polar.products.iterList()`                         | `polar.products.iter_list(None)`                         |
//! | `polar.customers.get(id, { timeout: 60 })`          | `polar.customers.get(id).timeout(Duration::from_secs(60))` |
//! | `polar.customerPortal.subscriptions.list()`         | `polar.customer_portal.subscriptions.list(None)`         |
//! | `webhooks.validateEvent(body, headers, secret)`     | `webhooks::validate_event(body, &headers, secret)`       |
//! | `polar.track({ name, external_customer_id })`       | `polar.track(TrackEvent { name, external_customer_id, .. })` |
//!
//! # Where things are
//!
//! - [`Polar`] and [`PolarOptions`]: the client, one field per API resource.
//! - [`resources`]: the resources, one file per resource, one method per endpoint.
//! - [`models`]: every request and response type, grouped by API area.
//! - [`webhooks`]: verify and parse webhooks.
//! - [`Error`]: what can go wrong.
//!
//! # Environments
//!
//! The client talks to production by default. Use [`Environment::Sandbox`] for the
//! sandbox; sandbox and production access tokens are separate.
//!
//! # Request options
//!
//! Every method returns a [`Request`]. Await it to send it, or set options first, the
//! same ones the TypeScript SDK takes as its last argument:
//!
//! ```no_run
//! # use std::time::Duration;
//! # async fn run(polar: polar::Polar) -> polar::Result<()> {
//! let state = polar
//!     .customers
//!     .get_state_external("customer_external_id")
//!     .timeout(Duration::from_secs(60))
//!     .access_token("polar_at_u_override")
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Pagination
//!
//! `list` returns one page. `iter_list` returns a [`Paginator`] that yields every item
//! and fetches pages as it goes:
//!
//! ```no_run
//! # async fn run(polar: polar::Polar) -> polar::Result<()> {
//! let mut products = polar.products.iter_list(None);
//! while let Some(product) = products.try_next().await? {
//!     println!("{}", product.name);
//! }
//! # Ok(())
//! # }
//! ```

#![warn(missing_debug_implementations)]

mod client;
mod error;
mod metering;
mod pagination;
mod request;
mod serde_helpers;
mod types;

pub mod models;
pub mod resources;
pub mod webhooks;

pub use client::{API_VERSION, Environment, Polar, PolarOptions, create_polar};
pub use error::{ApiError, Error, Result, ValidationError};
pub use metering::{
    Actor, ActorInput, DeliveryFailure, EventCallback, MemoryEventQueue, MeterQuery, MeteringError,
    RejectedCallback, TrackEvent,
};
pub use pagination::{CursorListResource, CursorPagination, ListResource, Pagination};
pub use request::{Paginator, Request};
pub use types::{Metadata, MetadataQuery, MetadataValue, OneOrMany, Patch};
