//! [`Webhooks`]: a webhook endpoint with one handler per event type.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use futures_util::future::BoxFuture;

use super::{WebhookError, WebhookHeaders, validate_event};
use crate::models::WebhookPayload;

/// The error a handler can fail with.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

type Handler =
    Arc<dyn Fn(WebhookPayload) -> BoxFuture<'static, Result<(), BoxError>> + Send + Sync>;
type ErrorHook = Arc<dyn Fn(&WebhookError) + Send + Sync>;

/// What a handler returns: `()`, or a `Result` whose error makes Polar retry the delivery.
pub trait HandlerResult {
    /// `Err` when the handler failed.
    fn into_result(self) -> Result<(), BoxError>;
}

impl HandlerResult for () {
    fn into_result(self) -> Result<(), BoxError> {
        Ok(())
    }
}

impl<E: Into<BoxError>> HandlerResult for Result<(), E> {
    fn into_result(self) -> Result<(), BoxError> {
        self.map_err(Into::into)
    }
}

/// A webhook endpoint: checks the signature, parses the event and calls your handlers.
///
/// It works like the `Webhooks` helper of Polar's JS framework adapters
/// (`@polar-sh/nextjs`, `@polar-sh/express`, ...): `on_payload` is called for every event
/// and `on_<event>` (like `on_order_paid`) for one event type.
///
/// ```no_run
/// use polar::webhooks::Webhooks;
///
/// let webhooks = Webhooks::new(std::env::var("POLAR_WEBHOOK_SECRET").unwrap())
///     .on_payload(|payload| async move {
///         println!("received {}", payload.event_type());
///     })
///     .on_order_paid(|event| async move {
///         // Return an error to make Polar retry the delivery.
///         fulfil(&event.data.id).await?;
///         Ok::<_, std::io::Error>(())
///     });
/// # async fn fulfil(_: &str) -> std::io::Result<()> { Ok(()) }
/// ```
///
/// Answers:
///
/// - **200** when the event was handled, or has no handler.
/// - **403** when the signature is invalid.
/// - **400** when the body is not a valid payload.
/// - **500** when a handler failed, so Polar retries the delivery.
///
/// Event types newer than this SDK are acknowledged with 200 and skipped.
#[derive(Clone)]
pub struct Webhooks {
    secret: Arc<str>,
    on_payload: Option<Handler>,
    handlers: HashMap<&'static str, Handler>,
    on_error: Option<ErrorHook>,
}

impl fmt::Debug for Webhooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut events: Vec<_> = self.handlers.keys().collect();
        events.sort();
        f.debug_struct("Webhooks")
            .field("on_payload", &self.on_payload.is_some())
            .field("events", &events)
            .finish_non_exhaustive()
    }
}

impl Webhooks {
    /// A webhook endpoint for your endpoint's signing secret.
    pub fn new(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into().into(),
            on_payload: None,
            handlers: HashMap::new(),
            on_error: None,
        }
    }

    /// Called for every event, next to its event handler.
    pub fn on_payload<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WebhookPayload) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: HandlerResult,
    {
        let handler = Arc::new(handler);
        self.on_payload = Some(Arc::new(move |payload| {
            let handler = handler.clone();
            Box::pin(async move { handler(payload).await.into_result() })
        }));
        self
    }

    /// Called when a delivery is rejected or a handler fails, for logging.
    pub fn on_error<F>(mut self, hook: F) -> Self
    where
        F: Fn(&WebhookError) + Send + Sync + 'static,
    {
        self.on_error = Some(Arc::new(hook));
        self
    }

    /// Registers the handler of one event type. The `on_<event>` methods call this.
    pub(super) fn on<T, F, Fut>(
        mut self,
        event: &'static str,
        extract: fn(WebhookPayload) -> Option<T>,
        handler: F,
    ) -> Self
    where
        T: Send + 'static,
        F: Fn(T) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: HandlerResult,
    {
        let handler = Arc::new(handler);
        self.handlers.insert(
            event,
            Arc::new(move |payload| {
                let handler = handler.clone();
                Box::pin(async move {
                    match extract(payload) {
                        Some(event) => handler(event).await.into_result(),
                        None => Ok(()),
                    }
                })
            }),
        );
        self
    }

    /// Handles one delivery: checks the signature, parses the event and runs its handlers.
    ///
    /// Pass the raw request body and the request headers. On error, answer Polar with
    /// [`WebhookError::status`].
    pub async fn handle(
        &self,
        body: impl AsRef<[u8]>,
        headers: &(impl WebhookHeaders + ?Sized),
    ) -> Result<(), WebhookError> {
        let result = self.run(body.as_ref(), headers).await;
        if let (Err(error), Some(hook)) = (&result, &self.on_error) {
            hook(error);
        }
        result
    }

    async fn run(
        &self,
        body: &[u8],
        headers: &(impl WebhookHeaders + ?Sized),
    ) -> Result<(), WebhookError> {
        let payload = match validate_event(body, headers, &self.secret) {
            Ok(payload) => payload,
            Err(WebhookError::UnknownType(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let handler = self.handlers.get(payload.event_type()).cloned();
        let (all, one) = match (&self.on_payload, handler) {
            (Some(all), Some(one)) => (Some(all(payload.clone())), Some(one(payload))),
            (Some(all), None) => (Some(all(payload)), None),
            (None, Some(one)) => (None, Some(one(payload))),
            (None, None) => return Ok(()),
        };
        let (all, one) = futures_util::future::join(
            async move {
                match all {
                    Some(future) => future.await,
                    None => Ok(()),
                }
            },
            async move {
                match one {
                    Some(future) => future.await,
                    None => Ok(()),
                }
            },
        )
        .await;
        all.and(one).map_err(WebhookError::Handler)
    }
}

#[cfg(feature = "axum")]
mod axum_handler {
    use std::pin::Pin;

    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{StatusCode, header};
    use axum::response::{IntoResponse, Response};

    use super::Webhooks;

    /// Webhook bodies are small; this only guards against abuse.
    const MAX_BODY: usize = 16 * 1024 * 1024;

    /// A [`Webhooks`] is an axum handler:
    ///
    /// ```no_run
    /// use axum::{Router, routing::post};
    /// use polar::webhooks::Webhooks;
    ///
    /// let webhooks = Webhooks::new("whsec_...").on_order_paid(|event| async move {
    ///     println!("order {} paid", event.data.id);
    /// });
    /// let app: Router = Router::new().route("/polar/webhooks", post(webhooks));
    /// ```
    impl<S> axum::handler::Handler<Webhooks, S> for Webhooks
    where
        S: Send + Sync + 'static,
    {
        type Future = Pin<Box<dyn Future<Output = Response> + Send>>;

        fn call(self, request: Request, _state: S) -> Self::Future {
            Box::pin(async move {
                let (parts, body) = request.into_parts();
                let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                };
                let (status, json) = match self.handle(&body, &parts.headers).await {
                    Ok(()) => (StatusCode::OK, r#"{"received":true}"#),
                    Err(error) => (
                        StatusCode::from_u16(error.status())
                            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                        r#"{"received":false}"#,
                    ),
                };
                (
                    status,
                    [(header::CONTENT_TYPE, "application/json")],
                    Body::from(json),
                )
                    .into_response()
            })
        }
    }
}
