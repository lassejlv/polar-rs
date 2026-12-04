//! Errors.

use serde::Deserialize;
use serde_json::Value;

use crate::metering::MeteringError;

/// `Result<T, polar::Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything that can go wrong when calling Polar.
///
/// The variants match the TypeScript SDK's error classes:
///
/// | TypeScript             | Rust                  |
/// | ---------------------- | --------------------- |
/// | `PolarNetworkError`    | [`Error::Network`]    |
/// | `PolarServerError`     | [`Error::Server`]     |
/// | `PolarRateLimitError`  | [`Error::RateLimit`]  |
/// | `PolarClientError`, `ResourceNotFound`, `HTTPValidationError`, ... | [`Error::Api`] |
///
/// ```no_run
/// # async fn run(polar: polar::Polar) -> polar::Result<()> {
/// match polar.products.get("product_id").await {
///     Ok(product) => println!("{}", product.name),
///     Err(error) if error.is_not_found() => println!("no such product"),
///     Err(error) => return Err(error),
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The request could not be sent or the response could not be read, including timeouts.
    #[error("Polar API network error: {0}")]
    Network(#[from] reqwest::Error),
    /// Polar answered with a 5xx status.
    #[error("Polar API returned a server error: {status} - {message}")]
    Server {
        /// The HTTP status.
        status: u16,
        /// The response body.
        message: String,
    },
    /// Polar answered with 429 Too Many Requests.
    #[error("Polar API rate limit exceeded")]
    RateLimit {
        /// Seconds to wait before retrying, from the `Retry-After` header.
        retry_after: Option<u64>,
    },
    /// Polar answered with a 4xx status, such as a missing resource or invalid input.
    #[error(transparent)]
    Api(#[from] ApiError),
    /// Polar's response didn't match the expected type.
    #[error("could not decode the Polar API response: {source}")]
    Decode {
        /// What didn't match.
        source: serde_json::Error,
        /// The response body.
        body: String,
    },
    /// The request could not be built, for example because the body couldn't be serialized.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// Tracking or delivering usage events failed.
    #[error(transparent)]
    Metering(#[from] MeteringError),
}

impl Error {
    /// The HTTP status of the response, when Polar answered.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Server { status, .. } => Some(*status),
            Self::RateLimit { .. } => Some(429),
            Self::Api(error) => Some(error.status),
            Self::Network(error) => error.status().map(|s| s.as_u16()),
            _ => None,
        }
    }

    /// The 4xx error Polar returned, if that is what happened.
    pub fn api_error(&self) -> Option<&ApiError> {
        match self {
            Self::Api(error) => Some(error),
            _ => None,
        }
    }

    /// Whether Polar answered 404 Not Found.
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }

    /// Whether the request timed out.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Network(error) if error.is_timeout())
    }
}

/// A 4xx response from Polar.
///
/// Polar's error bodies look like `{"error": "ResourceNotFound", "detail": "Not found"}`.
/// [`ApiError::error`] holds the error type, which is the class name in the TypeScript SDK.
///
/// ```no_run
/// # fn check(error: polar::Error) {
/// if let Some(api) = error.api_error() {
///     if api.is("NotPermitted") {
///         // ...
///     }
///     for invalid in api.validation_errors() {
///         println!("{:?}: {}", invalid.loc, invalid.msg);
///     }
/// }
/// # }
/// ```
#[derive(Debug, Clone, thiserror::Error)]
#[error("Polar API returned an error: {status} - {}", self.message())]
pub struct ApiError {
    /// The HTTP status.
    pub status: u16,
    /// The error type, like `ResourceNotFound`, `NotPermitted` or `RequestValidationError`.
    pub error: Option<String>,
    /// The error details: a message, or a list of validation errors.
    pub detail: Value,
    /// The raw response body.
    pub body: String,
}

impl ApiError {
    pub(crate) fn from_response(status: u16, body: String) -> Self {
        #[derive(Deserialize)]
        struct Body {
            error: Option<String>,
            #[serde(default)]
            detail: Value,
        }
        match serde_json::from_str::<Body>(&body) {
            Ok(parsed) => Self {
                status,
                error: parsed.error,
                detail: parsed.detail,
                body,
            },
            Err(_) => Self {
                status,
                error: None,
                detail: Value::Null,
                body,
            },
        }
    }

    /// Whether the error has this type, like `"ResourceNotFound"`.
    pub fn is(&self, error: &str) -> bool {
        self.error.as_deref() == Some(error)
    }

    /// A human readable message.
    pub fn message(&self) -> String {
        match &self.detail {
            Value::String(message) => message.clone(),
            Value::Null if self.body.is_empty() => "Client error".to_owned(),
            Value::Null => self.body.clone(),
            other => other.to_string(),
        }
    }

    /// The fields that failed validation, for 422 responses.
    pub fn validation_errors(&self) -> Vec<ValidationError> {
        serde_json::from_value(self.detail.clone()).unwrap_or_default()
    }
}

/// One invalid field of a request.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ValidationError {
    /// Where the error is, like `["body", "prices", 0, "price_amount"]`.
    pub loc: Vec<Value>,
    /// What is wrong.
    pub msg: String,
    /// The error code.
    #[serde(rename = "type")]
    pub kind: String,
    /// The value that was rejected.
    #[serde(default)]
    pub input: Option<Value>,
}
