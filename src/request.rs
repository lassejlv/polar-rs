//! Sending requests: [`Request`] and [`Paginator`].

use std::collections::VecDeque;
use std::fmt;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_core::Stream;
use futures_util::stream::{BoxStream, StreamExt};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::client::{API_VERSION, Client};
use crate::error::{ApiError, Error, Result};
use crate::pagination::ListResource;

/// Characters `encodeURIComponent` leaves alone.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Percent-encodes a path parameter.
pub(crate) fn encode_path(value: &str) -> String {
    utf8_percent_encode(value, PATH_SEGMENT).to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponseKind {
    Json,
    Text,
}

#[derive(Debug, Clone)]
struct Body {
    content_type: &'static str,
    bytes: Vec<u8>,
}

/// A request to the Polar API, ready to send.
///
/// Every resource method returns one. `.await` it to send it, or set options first:
///
/// ```no_run
/// # use std::time::Duration;
/// # async fn run(polar: polar::Polar) -> polar::Result<()> {
/// let product = polar
///     .products
///     .get("product_id")
///     .timeout(Duration::from_secs(30))
///     .await?;
/// # Ok(())
/// # }
/// ```
#[must_use = "a request does nothing until it is awaited"]
pub struct Request<T> {
    client: Client,
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    body: Option<Body>,
    timeout: Option<Duration>,
    access_token: Option<String>,
    organization_id: Option<String>,
    kind: ResponseKind,
    invalid: Option<String>,
    _response: PhantomData<fn() -> T>,
}

impl<T> Clone for Request<T> {
    fn clone(&self) -> Self {
        Self {
            client: self.client.clone(),
            method: self.method.clone(),
            path: self.path.clone(),
            query: self.query.clone(),
            body: self.body.clone(),
            timeout: self.timeout,
            access_token: self.access_token.clone(),
            organization_id: self.organization_id.clone(),
            kind: self.kind,
            invalid: self.invalid.clone(),
            _response: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Request<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("query", &self.query)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl<T> Request<T> {
    pub(crate) fn new(client: &Client, method: Method, path: impl Into<String>) -> Self {
        Self {
            client: client.clone(),
            method,
            path: path.into(),
            query: Vec::new(),
            body: None,
            timeout: None,
            access_token: None,
            organization_id: None,
            kind: ResponseKind::Json,
            invalid: None,
            _response: PhantomData,
        }
    }

    /// Overrides the client's timeout for this request.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sends this request with another access token.
    pub fn access_token(mut self, access_token: impl Into<String>) -> Self {
        self.access_token = Some(access_token.into());
        self
    }

    /// Acts on another organization for this request, with the `Polar-Organization` header.
    pub fn organization_id(mut self, organization_id: impl Into<String>) -> Self {
        self.organization_id = Some(organization_id.into());
        self
    }

    pub(crate) fn json<B: Serialize + ?Sized>(mut self, body: &B) -> Self {
        match serde_json::to_vec(body) {
            Ok(bytes) => {
                self.body = Some(Body {
                    content_type: "application/json",
                    bytes,
                })
            }
            Err(error) => self.invalid = Some(format!("could not serialize the body: {error}")),
        }
        self
    }

    pub(crate) fn json_opt<B: Serialize>(self, body: Option<&B>) -> Self {
        match body {
            Some(body) => self.json(body),
            None => self,
        }
    }

    pub(crate) fn form<B: Serialize + ?Sized>(mut self, body: &B) -> Self {
        match serde_urlencoded::to_string(body) {
            Ok(text) => {
                self.body = Some(Body {
                    content_type: "application/x-www-form-urlencoded",
                    bytes: text.into_bytes(),
                })
            }
            Err(error) => self.invalid = Some(format!("could not serialize the form: {error}")),
        }
        self
    }

    #[allow(dead_code)]
    pub(crate) fn form_opt<B: Serialize>(self, body: Option<&B>) -> Self {
        match body {
            Some(body) => self.form(body),
            None => self,
        }
    }

    /// Adds query parameters. Lists repeat the key; maps become `key[sub]=value`.
    pub(crate) fn query<Q: Serialize + ?Sized>(mut self, query: &Q) -> Self {
        match serde_json::to_value(query) {
            Ok(Value::Object(map)) => {
                for (key, value) in map {
                    push_query(&mut self.query, key, value);
                }
            }
            Ok(Value::Null) => {}
            Ok(other) => {
                self.invalid = Some(format!("query parameters must be an object, got {other}"))
            }
            Err(error) => self.invalid = Some(format!("could not serialize the query: {error}")),
        }
        self
    }

    pub(crate) fn text(mut self) -> Self {
        self.kind = ResponseKind::Text;
        self
    }

    fn set_page(&mut self, page: i64) {
        self.query.retain(|(key, _)| key != "page");
        self.query.push(("page".to_owned(), page.to_string()));
    }

    fn page(&self) -> Option<i64> {
        self.query
            .iter()
            .find(|(key, _)| key == "page")
            .and_then(|(_, value)| value.parse().ok())
    }

    async fn execute(self) -> Result<(u16, String)> {
        if let Some(message) = self.invalid {
            return Err(Error::InvalidRequest(message));
        }
        let client = &self.client;
        let mut url = reqwest::Url::parse(&format!("{}{}", client.base_url, self.path))
            .map_err(|error| Error::InvalidRequest(format!("invalid URL: {error}")))?;
        if !self.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&self.query);
        }
        let mut request = client
            .http
            .request(self.method, url)
            .header("Polar-Version", API_VERSION)
            .timeout(self.timeout.unwrap_or(client.timeout));
        let token = self.access_token.as_deref().unwrap_or(&client.access_token);
        if !token.is_empty() {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(organization_id) = self
            .organization_id
            .as_ref()
            .or(client.organization_id.as_ref())
        {
            request = request.header("Polar-Organization", organization_id);
        }
        if let Some(body) = self.body {
            request = request
                .header(CONTENT_TYPE, body.content_type)
                .body(body.bytes);
        }

        let response = request.send().await?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok());
        let text = response.text().await?;
        match status {
            429 => Err(Error::RateLimit { retry_after }),
            400..=499 => Err(Error::Api(ApiError::from_response(status, text))),
            500..=599 => Err(Error::Server {
                status,
                message: if text.is_empty() {
                    "Server error".to_owned()
                } else {
                    text
                },
            }),
            _ => Ok((status, text)),
        }
    }
}

impl<T: DeserializeOwned> Request<T> {
    /// Sends the request. Awaiting the request does the same.
    pub async fn send(self) -> Result<T> {
        let kind = self.kind;
        let (_, text) = self.execute().await?;
        let value = if kind == ResponseKind::Text {
            Value::String(text)
        } else if text.trim().is_empty() {
            Value::Null
        } else {
            return serde_json::from_str(&text)
                .map_err(|source| Error::Decode { source, body: text });
        };
        serde_json::from_value(value).map_err(|source| Error::Decode {
            source,
            body: String::new(),
        })
    }
}

impl<T: DeserializeOwned + Send + 'static> IntoFuture for Request<T> {
    type Output = Result<T>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}

impl<T: DeserializeOwned + Send + 'static> Request<ListResource<T>> {
    /// Turns a list request into a [`Paginator`] over every item of every page.
    pub fn paginate(self) -> Paginator<T> {
        Paginator {
            request: Some(self),
            stream: None,
        }
    }
}

fn push_query(out: &mut Vec<(String, String)>, key: String, value: Value) {
    match value {
        Value::Null => {}
        Value::Bool(value) => out.push((key, value.to_string())),
        Value::Number(value) => out.push((key, value.to_string())),
        Value::String(value) => out.push((key, value)),
        Value::Array(items) => {
            for item in items {
                push_query(out, key.clone(), item);
            }
        }
        Value::Object(map) => {
            for (sub, item) in map {
                push_query(out, format!("{key}[{sub}]"), item);
            }
        }
    }
}

/// Every item of a paged list, fetched one page at a time.
///
/// Returned by the `iter_*` methods, like `iterList` in the TypeScript SDK. It is a
/// [`Stream`], and [`Paginator::try_next`] reads it without importing any trait:
///
/// ```no_run
/// # async fn run(polar: polar::Polar) -> polar::Result<()> {
/// let mut customers = polar.customers.iter_list(None);
/// while let Some(customer) = customers.try_next().await? {
///     println!("{}", customer.id());
/// }
///
/// let all_orders = polar.orders.iter_list(None).try_collect().await?;
/// # Ok(())
/// # }
/// ```
#[must_use = "a paginator does nothing until it is polled"]
pub struct Paginator<T> {
    request: Option<Request<ListResource<T>>>,
    stream: Option<BoxStream<'static, Result<T>>>,
}

impl<T> fmt::Debug for Paginator<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Paginator")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl<T: DeserializeOwned + Send + 'static> Paginator<T> {
    /// Overrides the client's timeout for every page request.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.request = self.request.map(|r| r.timeout(timeout));
        self
    }

    /// Fetches every page with another access token.
    pub fn access_token(mut self, access_token: impl Into<String>) -> Self {
        let token = access_token.into();
        self.request = self.request.map(|r| r.access_token(token));
        self
    }

    /// The next item, or `None` after the last one.
    pub async fn try_next(&mut self) -> Result<Option<T>> {
        self.next().await.transpose()
    }

    /// Every remaining item.
    pub async fn try_collect(mut self) -> Result<Vec<T>> {
        let mut items = Vec::new();
        while let Some(item) = self.try_next().await? {
            items.push(item);
        }
        Ok(items)
    }

    fn start(request: Request<ListResource<T>>) -> BoxStream<'static, Result<T>> {
        struct State<T> {
            request: Request<ListResource<T>>,
            page: i64,
            items: VecDeque<T>,
            done: bool,
        }
        let page = request.page().unwrap_or(1);
        let state = State {
            request,
            page,
            items: VecDeque::new(),
            done: false,
        };
        futures_util::stream::try_unfold(state, |mut state| async move {
            loop {
                if let Some(item) = state.items.pop_front() {
                    return Ok(Some((item, state)));
                }
                if state.done {
                    return Ok(None);
                }
                let mut request = state.request.clone();
                request.set_page(state.page);
                let page = request.send().await?;
                state.done = page.items.is_empty() || state.page >= page.pagination.max_page;
                state.page += 1;
                state.items.extend(page.items);
            }
        })
        .boxed()
    }
}

impl<T: DeserializeOwned + Send + 'static> Stream for Paginator<T> {
    type Item = Result<T>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<T>>> {
        let this = &mut *self;
        if this.stream.is_none() {
            let Some(request) = this.request.take() else {
                return Poll::Ready(None);
            };
            this.stream = Some(Self::start(request));
        }
        this.stream
            .as_mut()
            .map_or(Poll::Ready(None), |stream| stream.as_mut().poll_next(cx))
    }
}
