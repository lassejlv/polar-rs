//! Usage tracking: [`Polar::track`], [`Polar::meter`] and [`Polar::actor`].
//!
//! Tracked events go into an in-memory queue that sends them to Polar in batches, by size
//! or after a short interval, and retries network errors, server errors and rate limits.
//! Call [`Polar::flush`] before a short-lived process (a serverless handler) returns, and
//! [`Polar::close`] when a long-running server shuts down.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Serialize;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::client::{Client, Polar, PolarOptions};
use crate::error::{Error, Result};
use crate::models::CustomerMeter;
use crate::pagination::ListResource;
use crate::request::Request;
use crate::types::Metadata;

const DEFAULT_DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

/// Settings of the in-memory event queue, like `MemoryEventQueue` in the TypeScript SDK.
///
/// ```
/// use polar::{MemoryEventQueue, PolarOptions};
///
/// let options = PolarOptions {
///     access_token: "polar_oat_xxx".into(),
///     event_queue: Some(MemoryEventQueue { batch_size: 50, ..Default::default() }),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEventQueue {
    /// Most events per HTTP request. 100 by default.
    pub batch_size: usize,
    /// How long to collect a batch after its first event. One second by default.
    pub batch_interval: Duration,
    /// Attempts per batch, including the first. 3 by default.
    pub max_attempts: u32,
}

impl Default for MemoryEventQueue {
    fn default() -> Self {
        Self {
            batch_size: 100,
            batch_interval: Duration::from_secs(1),
            max_attempts: 3,
        }
    }
}

/// Called with the events of a batch Polar accepted.
pub type EventCallback = Arc<dyn Fn(&[TrackEvent]) + Send + Sync>;

/// Called with the events of a batch that could not be delivered, and why.
pub type RejectedCallback = Arc<dyn Fn(&[TrackEvent], &str) + Send + Sync>;

/// A usage event for [`Polar::track`].
///
/// Set exactly one of `customer_id` and `external_customer_id`. `timestamp` defaults to
/// the time of the `track` call and `external_id` to a random UUID, which Polar uses to
/// drop duplicates.
///
/// ```
/// use polar::{TrackEvent, metadata};
///
/// let event = TrackEvent {
///     name: "api_request".into(),
///     external_customer_id: Some("customer_123".into()),
///     metadata: metadata! { "tokens" => 42 },
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TrackEvent {
    /// The event name, which meters filter on.
    pub name: String,
    /// The Polar customer ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    /// The customer's ID in your system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_customer_id: Option<String>,
    /// The Polar member ID, with `customer_id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    /// The member's ID in your system, with `external_customer_id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_member_id: Option<String>,
    /// When the event happened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
    /// Your unique ID for the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// The ID of the parent event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// The organization, when the access token can reach several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization_id: Option<String>,
    /// Data attached to the event, which meters can aggregate.
    #[serde(skip_serializing_if = "Metadata::is_empty")]
    pub metadata: Metadata,
}

/// The customer, and optionally the member, an [`Actor`] acts for.
///
/// Use either the Polar IDs or your own (external) IDs, not both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActorInput {
    /// The Polar customer ID.
    pub customer_id: Option<String>,
    /// The customer's ID in your system.
    pub external_customer_id: Option<String>,
    /// The Polar member ID, with `customer_id`.
    pub member_id: Option<String>,
    /// The member's ID in your system, with `external_customer_id`.
    pub external_member_id: Option<String>,
}

impl ActorInput {
    /// A customer by Polar ID.
    pub fn customer(customer_id: impl Into<String>) -> Self {
        Self {
            customer_id: Some(customer_id.into()),
            ..Default::default()
        }
    }

    /// A customer by your own ID.
    pub fn external_customer(external_customer_id: impl Into<String>) -> Self {
        Self {
            external_customer_id: Some(external_customer_id.into()),
            ..Default::default()
        }
    }

    /// Adds a member, by the same kind of ID as the customer.
    pub fn member(mut self, member_id: impl Into<String>) -> Self {
        if self.customer_id.is_some() {
            self.member_id = Some(member_id.into());
        } else {
            self.external_member_id = Some(member_id.into());
        }
        self
    }
}

/// Which meter to read with [`Polar::meter`], and for which customer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeterQuery {
    /// The meter ID.
    pub meter_id: String,
    /// The Polar customer ID.
    pub customer_id: Option<String>,
    /// The customer's ID in your system.
    pub external_customer_id: Option<String>,
}

/// Events that could not be delivered, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveryFailure {
    /// The events.
    pub events: Vec<TrackEvent>,
    /// Why they weren't delivered.
    pub reason: String,
}

/// Why tracking or delivering events failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MeteringError {
    /// The customer or member IDs don't fit together.
    #[error("{0}")]
    InvalidActor(&'static str),
    /// The client was created with `event_queue: None`.
    #[error("configure an event_queue on the Polar client to track or flush events")]
    NoQueue,
    /// [`Polar::close`] was called.
    #[error("the Polar client is closed")]
    Closed,
    /// Delivery wasn't confirmed in time. The events may still arrive.
    #[error("event delivery was not confirmed within {0:?}")]
    Timeout(Duration),
    /// Some events could not be delivered.
    #[error("{} event(s) could not be delivered: {}", count_events(.0), first_reason(.0))]
    Delivery(Vec<DeliveryFailure>),
}

fn count_events(failures: &[DeliveryFailure]) -> usize {
    failures.iter().map(|f| f.events.len()).sum()
}

fn first_reason(failures: &[DeliveryFailure]) -> &str {
    failures.first().map_or("", |f| f.reason.as_str())
}

fn validate(
    customer_id: &Option<String>,
    external_customer_id: &Option<String>,
    member_id: &Option<String>,
    external_member_id: &Option<String>,
) -> Result<()> {
    if customer_id.is_some() == external_customer_id.is_some() {
        return Err(MeteringError::InvalidActor(
            "provide exactly one customer_id or external_customer_id",
        )
        .into());
    }
    if member_id.is_some() && customer_id.is_none() {
        return Err(MeteringError::InvalidActor("member_id requires customer_id").into());
    }
    if external_member_id.is_some() && external_customer_id.is_none() {
        return Err(MeteringError::InvalidActor(
            "external_member_id requires external_customer_id",
        )
        .into());
    }
    Ok(())
}

/// Tracks events and reads meters for one customer, from [`Polar::actor`].
///
/// ```no_run
/// use polar::{ActorInput, TrackEvent, metadata};
///
/// # async fn run(polar: polar::Polar) -> polar::Result<()> {
/// let actor = polar.actor(ActorInput::external_customer("customer_123"));
/// actor
///     .track(TrackEvent { name: "api_request".into(), metadata: metadata! { "tokens" => 42 }, ..Default::default() })
///     .await?;
/// let usage = actor.meter("meter_uuid").await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Actor {
    polar: Polar,
    input: ActorInput,
}

impl fmt::Debug for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Actor")
            .field("input", &self.input)
            .finish_non_exhaustive()
    }
}

impl Actor {
    /// The customer this actor acts for.
    pub fn input(&self) -> &ActorInput {
        &self.input
    }

    /// Tracks an event for this customer. The event's own customer and member IDs are replaced.
    pub async fn track(&self, mut event: TrackEvent) -> Result<()> {
        event.customer_id = self.input.customer_id.clone();
        event.external_customer_id = self.input.external_customer_id.clone();
        event.member_id = self.input.member_id.clone();
        event.external_member_id = self.input.external_member_id.clone();
        self.polar.track(event).await
    }

    /// Reads one of this customer's meters. `None` when the customer has no such meter.
    pub async fn meter(&self, meter_id: impl Into<String>) -> Result<Option<CustomerMeter>> {
        self.polar
            .meter(MeterQuery {
                meter_id: meter_id.into(),
                customer_id: self.input.customer_id.clone(),
                external_customer_id: self.input.external_customer_id.clone(),
            })
            .await
    }
}

impl Polar {
    /// Queues a usage event for delivery to Polar.
    ///
    /// Returns once the event is queued; it is sent in the background. Fails when the
    /// customer IDs don't fit together, the queue is turned off or the client is closed.
    ///
    /// ```no_run
    /// use polar::TrackEvent;
    ///
    /// # async fn run(polar: polar::Polar) -> polar::Result<()> {
    /// polar
    ///     .track(TrackEvent {
    ///         name: "api_request".into(),
    ///         external_customer_id: Some("customer_123".into()),
    ///         ..Default::default()
    ///     })
    ///     .await?;
    /// polar.flush().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn track(&self, event: TrackEvent) -> Result<()> {
        self.metering.track(event)
    }

    /// Reads a customer's meter: consumed units, credited units and balance.
    /// `None` when the customer has no such meter.
    pub async fn meter(&self, query: MeterQuery) -> Result<Option<CustomerMeter>> {
        validate(
            &query.customer_id,
            &query.external_customer_id,
            &None,
            &None,
        )?;
        #[derive(Serialize)]
        struct Params<'a> {
            meter_id: &'a str,
            customer_id: Option<&'a str>,
            external_customer_id: Option<&'a str>,
            limit: u32,
        }
        let params = Params {
            meter_id: &query.meter_id,
            customer_id: query.customer_id.as_deref(),
            external_customer_id: query.external_customer_id.as_deref(),
            limit: 1,
        };
        let page: ListResource<CustomerMeter> =
            Request::new(&self.metering.client, Method::GET, "/v1/customer-meters/")
                .query(&params)
                .send()
                .await?;
        Ok(page.items.into_iter().next())
    }

    /// Binds a customer, and optionally a member, to track events and read meters.
    pub fn actor(&self, input: ActorInput) -> Actor {
        Actor {
            polar: self.clone(),
            input,
        }
    }

    /// Waits until every event tracked before this call is delivered or dropped.
    ///
    /// Fails with [`MeteringError::Delivery`] when events could not be delivered, and with
    /// [`MeteringError::Timeout`] after 30 seconds. Call it before a serverless handler
    /// returns, so the function doesn't freeze with events in the queue.
    pub async fn flush(&self) -> Result<()> {
        self.flush_timeout(DEFAULT_DELIVERY_TIMEOUT).await
    }

    /// [`Polar::flush`] with another timeout.
    pub async fn flush_timeout(&self, timeout: Duration) -> Result<()> {
        self.metering.flush(timeout).await
    }

    /// Delivers the queued events and stops accepting new ones.
    ///
    /// Call it when your server shuts down. Closing twice is fine.
    pub async fn close(&self) -> Result<()> {
        self.close_timeout(DEFAULT_DELIVERY_TIMEOUT).await
    }

    /// [`Polar::close`] with another timeout.
    pub async fn close_timeout(&self, timeout: Duration) -> Result<()> {
        self.metering.close(timeout).await
    }
}

// --------------------------------------------------------------------------------------
// The queue
// --------------------------------------------------------------------------------------

pub(crate) struct Metering {
    pub(crate) client: Client,
    queue: Option<Arc<Queue>>,
    closed: AtomicBool,
}

impl fmt::Debug for Metering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Metering").finish_non_exhaustive()
    }
}

struct Queue {
    options: MemoryEventQueue,
    state: Mutex<QueueState>,
    wake: Notify,
    settled: watch::Sender<u64>,
    on_ack: Option<EventCallback>,
    on_rejected: Option<RejectedCallback>,
}

#[derive(Default)]
struct QueueState {
    pending: VecDeque<Queued>,
    last_seq: u64,
    flushing: bool,
    closing: bool,
    failures: Vec<(u64, DeliveryFailure)>,
    worker: Option<JoinHandle<()>>,
}

struct Queued {
    seq: u64,
    at: Instant,
    event: TrackEvent,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Metering {
    pub(crate) fn new(client: Client, options: &PolarOptions) -> Self {
        let queue = options.event_queue.clone().map(|mut queue| {
            queue.batch_size = queue.batch_size.max(1);
            queue.max_attempts = queue.max_attempts.max(1);
            Arc::new(Queue {
                options: queue,
                state: Mutex::new(QueueState::default()),
                wake: Notify::new(),
                settled: watch::channel(0).0,
                on_ack: options.on_event_ack.clone(),
                on_rejected: options.on_event_rejected.clone(),
            })
        });
        Self {
            client,
            queue,
            closed: AtomicBool::new(false),
        }
    }

    fn queue(&self) -> Result<&Arc<Queue>> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(MeteringError::Closed.into());
        }
        self.queue
            .as_ref()
            .ok_or_else(|| MeteringError::NoQueue.into())
    }

    fn track(&self, mut event: TrackEvent) -> Result<()> {
        validate(
            &event.customer_id,
            &event.external_customer_id,
            &event.member_id,
            &event.external_member_id,
        )?;
        let queue = self.queue()?;
        event.timestamp.get_or_insert_with(Utc::now);
        if event.external_id.as_deref().is_none_or(str::is_empty) {
            event.external_id = Some(uuid::Uuid::new_v4().to_string());
        }
        let mut state = queue.lock();
        state.last_seq += 1;
        let seq = state.last_seq;
        state.pending.push_back(Queued {
            seq,
            at: Instant::now(),
            event,
        });
        if state.worker.is_none() {
            state.worker = Some(tokio::spawn(worker(queue.clone(), self.client.clone())));
        }
        drop(state);
        queue.wake.notify_one();
        Ok(())
    }

    async fn flush(&self, timeout: Duration) -> Result<()> {
        let queue = self.queue()?;
        wait_for_delivery(queue, timeout).await
    }

    async fn close(&self, timeout: Duration) -> Result<()> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let Some(queue) = &self.queue else {
            return Ok(());
        };
        queue.lock().closing = true;
        let delivered = wait_for_delivery(queue, timeout).await;
        let worker = queue.lock().worker.take();
        if let Some(worker) = worker {
            queue.wake.notify_one();
            if delivered.is_err() {
                worker.abort();
            } else {
                let _ = tokio::time::timeout(timeout, worker).await;
            }
        }
        delivered
    }
}

impl Drop for Metering {
    fn drop(&mut self) {
        // The last client is gone: send what is left, then let the worker stop.
        if let Some(queue) = &self.queue {
            queue.lock().closing = true;
            queue.wake.notify_one();
        }
    }
}

async fn wait_for_delivery(queue: &Arc<Queue>, timeout: Duration) -> Result<()> {
    let target = {
        let mut state = queue.lock();
        state.flushing = true;
        state.last_seq
    };
    queue.wake.notify_one();
    let mut settled = queue.settled.subscribe();
    if tokio::time::timeout(timeout, settled.wait_for(|seq| *seq >= target))
        .await
        .is_err()
    {
        return Err(MeteringError::Timeout(timeout).into());
    }
    let failures: Vec<DeliveryFailure> = {
        let mut state = queue.lock();
        let (reported, kept) = std::mem::take(&mut state.failures)
            .into_iter()
            .partition(|(seq, _)| *seq <= target);
        state.failures = kept;
        reported.into_iter().map(|(_, failure)| failure).collect()
    };
    if failures.is_empty() {
        Ok(())
    } else {
        Err(MeteringError::Delivery(failures).into())
    }
}

enum Next {
    Send(Vec<Queued>),
    WaitUntil(Instant),
    Wait,
    Stop,
}

/// What the worker does next. Kept out of the async function so the lock is never held
/// across an `.await`.
fn next_step(queue: &Queue) -> Next {
    let mut state = queue.lock();
    let Some(first) = state.pending.front() else {
        state.flushing = false;
        return if state.closing {
            Next::Stop
        } else {
            Next::Wait
        };
    };
    let due = first.at + queue.options.batch_interval;
    if state.flushing
        || state.closing
        || state.pending.len() >= queue.options.batch_size
        || due <= Instant::now()
    {
        let take = state.pending.len().min(queue.options.batch_size);
        Next::Send(state.pending.drain(..take).collect())
    } else {
        Next::WaitUntil(due)
    }
}

async fn worker(queue: Arc<Queue>, client: Client) {
    loop {
        let batch = match next_step(&queue) {
            Next::Send(batch) => batch,
            Next::WaitUntil(due) => {
                let _ = tokio::time::timeout_at(due, queue.wake.notified()).await;
                continue;
            }
            Next::Wait => {
                queue.wake.notified().await;
                continue;
            }
            Next::Stop => return,
        };

        let last_seq = batch.last().map_or(0, |queued| queued.seq);
        let events: Vec<TrackEvent> = batch.into_iter().map(|queued| queued.event).collect();
        match deliver(&client, &events, queue.options.max_attempts).await {
            Ok(()) => {
                if let Some(on_ack) = &queue.on_ack {
                    on_ack(&events);
                }
            }
            Err(reason) => {
                if let Some(on_rejected) = &queue.on_rejected {
                    on_rejected(&events, &reason);
                }
                queue
                    .lock()
                    .failures
                    .push((last_seq, DeliveryFailure { events, reason }));
            }
        }
        queue.settled.send_replace(last_seq);
    }
}

async fn deliver(client: &Client, events: &[TrackEvent], max_attempts: u32) -> Result<(), String> {
    #[derive(Serialize)]
    struct Ingest<'a> {
        events: &'a [TrackEvent],
    }
    let mut attempt = 0;
    loop {
        attempt += 1;
        let result = Request::<serde_json::Value>::new(client, Method::POST, "/v1/events/ingest")
            .json(&Ingest { events })
            .send()
            .await;
        let error = match result {
            Ok(_) => return Ok(()),
            Err(error) => error,
        };
        let wait = match &error {
            Error::Network(_) | Error::Server { .. } => Some(backoff(attempt)),
            Error::RateLimit { retry_after } => Some(
                retry_after
                    .map_or_else(|| backoff(attempt), Duration::from_secs)
                    .min(MAX_RETRY_AFTER),
            ),
            Error::Api(api) if matches!(api.status, 401 | 403 | 408) => Some(backoff(attempt)),
            _ => None,
        };
        match wait {
            Some(wait) if attempt < max_attempts => tokio::time::sleep(wait).await,
            _ => return Err(error.to_string()),
        }
    }
}

/// Exponential backoff with jitter: about 0.5 s, 1 s, 2 s, ... up to 30 s.
fn backoff(attempt: u32) -> Duration {
    let base = Duration::from_millis(250 << attempt.min(7)).min(Duration::from_secs(30));
    let jitter = (uuid::Uuid::new_v4().as_u128() % 1000) as f64 / 1000.0;
    base.mul_f64(0.5 + jitter / 2.0)
}
