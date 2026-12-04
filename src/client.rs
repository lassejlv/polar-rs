//! The [`Polar`] client and its options.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::metering::{EventCallback, MemoryEventQueue, Metering, RejectedCallback};
use crate::resources::{
    BenefitGrants, Benefits, CheckoutLinks, Checkouts, CustomFields, CustomerMeters,
    CustomerPortal, CustomerSeats, CustomerSessions, Customers, Discounts, Disputes, EventTypes,
    Events, Files, LicenseKeys, Meters, Metrics, OAuth2, Orders, Organizations, Payments, Products,
    Refunds, Subscriptions, Webhooks,
};

/// The Polar API version this SDK is built for. It is sent in the `Polar-Version` header.
pub const API_VERSION: &str = "2026-10";

const USER_AGENT: &str = concat!("polar-sdk-rust/", env!("CARGO_PKG_VERSION"));

/// Which Polar environment to talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Environment {
    /// `https://api.polar.sh`
    #[default]
    Production,
    /// `https://sandbox-api.polar.sh`
    Sandbox,
}

impl Environment {
    /// The base URL of the environment.
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Production => "https://api.polar.sh",
            Self::Sandbox => "https://sandbox-api.polar.sh",
        }
    }
}

/// Options for [`Polar::new`], like the options of `createPolar` in the TypeScript SDK.
///
/// ```
/// use polar::{Environment, PolarOptions};
///
/// let options = PolarOptions {
///     access_token: "polar_oat_xxx".into(),
///     environment: Environment::Sandbox,
///     ..Default::default()
/// };
/// ```
#[derive(Clone)]
pub struct PolarOptions {
    /// An organization access token, personal access token or OAuth access token.
    pub access_token: String,
    /// Production or sandbox. Production by default.
    pub environment: Environment,
    /// Overrides the environment's URL, for example to point at a mock server.
    pub base_url: Option<String>,
    /// Default timeout of a request. Five seconds by default, like the TypeScript SDK.
    pub timeout: Duration,
    /// The organization to act on, sent in the `Polar-Organization` header.
    ///
    /// OAuth and personal access tokens can reach every organization of the user; set this
    /// to limit the client to one. Organization access tokens don't need it.
    pub organization_id: Option<String>,
    /// The queue behind [`Polar::track`]. Set to `None` to turn event tracking off.
    pub event_queue: Option<MemoryEventQueue>,
    /// Called with every batch of tracked events Polar accepted.
    pub on_event_ack: Option<EventCallback>,
    /// Called with every batch of tracked events that could not be delivered.
    pub on_event_rejected: Option<RejectedCallback>,
    /// The HTTP client to send requests with. One is created when `None`.
    pub http_client: Option<reqwest::Client>,
}

impl Default for PolarOptions {
    fn default() -> Self {
        Self {
            access_token: String::new(),
            environment: Environment::Production,
            base_url: None,
            timeout: Duration::from_secs(5),
            organization_id: None,
            event_queue: Some(MemoryEventQueue::default()),
            on_event_ack: None,
            on_event_rejected: None,
            http_client: None,
        }
    }
}

impl fmt::Debug for PolarOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PolarOptions")
            .field("access_token", &"<redacted>")
            .field("environment", &self.environment)
            .field("base_url", &self.base_url)
            .field("timeout", &self.timeout)
            .field("organization_id", &self.organization_id)
            .field("event_queue", &self.event_queue)
            .finish_non_exhaustive()
    }
}

/// The Polar API client.
///
/// Create one when your app starts and share it: it is cheap to clone, and clones share
/// the connection pool and the event queue.
///
/// ```no_run
/// use polar::{Polar, PolarOptions};
///
/// # async fn run() -> polar::Result<()> {
/// let polar = Polar::new(PolarOptions {
///     access_token: std::env::var("POLAR_ACCESS_TOKEN").unwrap(),
///     ..Default::default()
/// });
///
/// let product = polar.products.get("product_id").await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Polar {
    /// Benefit grants.
    pub benefit_grants: BenefitGrants,
    /// Benefits.
    pub benefits: Benefits,
    /// Checkout links.
    pub checkout_links: CheckoutLinks,
    /// Checkout sessions.
    pub checkouts: Checkouts,
    /// Custom fields.
    pub custom_fields: CustomFields,
    /// Customer meters.
    pub customer_meters: CustomerMeters,
    /// The customer portal API, used with a customer session token.
    pub customer_portal: CustomerPortal,
    /// Customer seats.
    pub customer_seats: CustomerSeats,
    /// Customer sessions.
    pub customer_sessions: CustomerSessions,
    /// Customers.
    pub customers: Customers,
    /// Discounts.
    pub discounts: Discounts,
    /// Disputes.
    pub disputes: Disputes,
    /// Event types.
    pub event_types: EventTypes,
    /// Events.
    pub events: Events,
    /// Files.
    pub files: Files,
    /// License keys.
    pub license_keys: LicenseKeys,
    /// Meters.
    pub meters: Meters,
    /// Metrics.
    pub metrics: Metrics,
    /// OAuth 2.0.
    pub oauth2: OAuth2,
    /// Orders.
    pub orders: Orders,
    /// Organizations.
    pub organizations: Organizations,
    /// Payments.
    pub payments: Payments,
    /// Products.
    pub products: Products,
    /// Refunds.
    pub refunds: Refunds,
    /// Subscriptions.
    pub subscriptions: Subscriptions,
    /// Webhook endpoints and deliveries.
    pub webhooks: Webhooks,
    pub(crate) metering: Arc<Metering>,
}

/// Creates a client, like `createPolar` in the TypeScript SDK. Same as [`Polar::new`].
pub fn create_polar(options: PolarOptions) -> Polar {
    Polar::new(options)
}

impl Polar {
    /// Creates a client.
    ///
    /// # Panics
    ///
    /// When no HTTP client is given and the TLS backend can't be initialized, like
    /// [`reqwest::Client::new`].
    pub fn new(options: PolarOptions) -> Self {
        let http = options.http_client.clone().unwrap_or_else(|| {
            reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .build()
                .expect("failed to create the HTTP client")
        });
        let base_url = options
            .base_url
            .clone()
            .unwrap_or_else(|| options.environment.base_url().to_owned());
        let client = Client(Arc::new(ClientInner {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            access_token: options.access_token.clone(),
            organization_id: options.organization_id.clone(),
            timeout: options.timeout,
        }));
        let metering = Arc::new(Metering::new(client.clone(), &options));
        Self {
            benefit_grants: BenefitGrants::new(client.clone()),
            benefits: Benefits::new(client.clone()),
            checkout_links: CheckoutLinks::new(client.clone()),
            checkouts: Checkouts::new(client.clone()),
            custom_fields: CustomFields::new(client.clone()),
            customer_meters: CustomerMeters::new(client.clone()),
            customer_portal: CustomerPortal::new(client.clone()),
            customer_seats: CustomerSeats::new(client.clone()),
            customer_sessions: CustomerSessions::new(client.clone()),
            customers: Customers::new(client.clone()),
            discounts: Discounts::new(client.clone()),
            disputes: Disputes::new(client.clone()),
            event_types: EventTypes::new(client.clone()),
            events: Events::new(client.clone()),
            files: Files::new(client.clone()),
            license_keys: LicenseKeys::new(client.clone()),
            meters: Meters::new(client.clone()),
            metrics: Metrics::new(client.clone()),
            oauth2: OAuth2::new(client.clone()),
            orders: Orders::new(client.clone()),
            organizations: Organizations::new(client.clone()),
            payments: Payments::new(client.clone()),
            products: Products::new(client.clone()),
            refunds: Refunds::new(client.clone()),
            subscriptions: Subscriptions::new(client.clone()),
            webhooks: Webhooks::new(client),
            metering,
        }
    }
}

/// The connection shared by every resource of a [`Polar`] client.
#[derive(Clone)]
pub(crate) struct Client(Arc<ClientInner>);

pub(crate) struct ClientInner {
    pub(crate) http: reqwest::Client,
    pub(crate) base_url: String,
    pub(crate) access_token: String,
    pub(crate) organization_id: Option<String>,
    pub(crate) timeout: Duration,
}

impl std::ops::Deref for Client {
    type Target = ClientInner;

    fn deref(&self) -> &ClientInner {
        &self.0
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base_url", &self.base_url)
            .field("organization_id", &self.organization_id)
            .finish_non_exhaustive()
    }
}
