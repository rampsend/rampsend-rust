//! Error types.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

/// Anything that can go wrong in a call.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The API answered with an error status.
    #[error("{0}")]
    Api(Box<ApiError>),
    /// HTTP 409 `confirm_required`: a kind of conflict ([`Error::kind`] is
    /// [`ErrorKind::Conflict`]) that the API answers to connected apps (OAuth) for smaller
    /// destructive calls. Show [`ConfirmationRequest::summary`] (and warnings) to a person and,
    /// only after they agree, repeat the same call with its `confirm_token`. The SDK never does
    /// that by itself. (Big two-step actions answer 202 instead: a successful
    /// [`crate::Confirmable::Pending`], not an error.)
    #[error("confirmation required: {}", .0.message)]
    ConfirmationRequired(Box<ConfirmationRequired>),
    /// No response: the connection failed or was cut.
    #[error("connection error: {0}")]
    Connection(String),
    /// No response within the timeout.
    #[error("the request timed out")]
    Timeout,
    /// The server answered with a redirect; redirects are never followed.
    #[error("unexpected redirect (HTTP {status}); redirects are not followed")]
    Redirect {
        /// The 3xx status.
        status: u16,
    },
    /// The response body was larger than the configured limit.
    #[error("the response is larger than the {limit}-byte limit")]
    ResponseTooLarge {
        /// The limit in bytes.
        limit: usize,
    },
    /// The response couldn't be read as the expected JSON.
    #[error("could not read the response: {0}")]
    Decode(String),
    /// The client is misconfigured (key, base URL, …).
    #[error("invalid configuration: {0}")]
    Config(String),
    /// An argument was refused before sending (empty path value, bad header, …).
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// The JSON request body is over the API's limit; nothing was sent.
    #[error("the request body is {size} bytes, over the {limit}-byte limit; upload large files with emails.attachments.create")]
    RequestTooLarge {
        /// The encoded body size in bytes.
        size: usize,
        /// The limit in bytes ([`crate::MAX_REQUEST_BODY_BYTES`]).
        limit: usize,
    },
    /// A paginated listing returned a cursor it had already returned.
    #[error("the server repeated a pagination cursor; stopped to avoid a loop")]
    PaginationLoop,
    /// A paginated listing went on for more pages than the client follows.
    #[error("stopped after {0} pages")]
    TooManyPages(u32),
    /// A webhook payload failed verification.
    #[error("webhook verification failed: {0}")]
    WebhookVerification(#[from] crate::webhooks::WebhookVerificationError),
}

impl Error {
    /// The API error, when the server answered with one.
    pub fn as_api(&self) -> Option<&ApiError> {
        match self {
            Error::Api(e) => Some(e),
            _ => None,
        }
    }

    /// The HTTP status, when there was a response.
    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Api(e) => Some(e.status),
            Error::ConfirmationRequired(c) => Some(c.status),
            Error::Redirect { status } => Some(*status),
            _ => None,
        }
    }

    /// The stable error code: the API's `code` for API errors, and for failures on this side
    /// `network_error` (no response), `timeout`, `unexpected_redirect` (a 3xx, never followed
    /// or retried), `invalid_response` (an unreadable or oversized answer, a pagination loop) or `payload_too_large` (body over 4,000,000
    /// bytes, not sent). `None` for configuration / argument / webhook errors.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Api(e) => e.code.as_deref(),
            Error::ConfirmationRequired(c) => Some(&c.code),
            Error::Connection(_) => Some("network_error"),
            Error::Timeout => Some("timeout"),
            Error::Redirect { .. } => Some("unexpected_redirect"),
            Error::ResponseTooLarge { .. } | Error::Decode(_) | Error::PaginationLoop | Error::TooManyPages(_) => {
                Some("invalid_response")
            }
            Error::RequestTooLarge { .. } => Some("payload_too_large"),
            _ => None,
        }
    }

    /// A human-readable message (the API's `detail` for API errors).
    pub fn message(&self) -> String {
        match self {
            Error::Api(e) if !e.message.is_empty() => e.message.clone(),
            Error::ConfirmationRequired(c) if !c.message.is_empty() => c.message.clone(),
            other => other.to_string(),
        }
    }

    /// `X-Request-Id` of the answer, when there was one; quote it to support.
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Error::Api(e) => e.request_id.as_deref(),
            Error::ConfirmationRequired(c) => c.request_id.as_deref(),
            _ => None,
        }
    }

    /// Per-field problems (JSON pointers) from the error body; empty when there are none.
    pub fn errors(&self) -> &[FieldError] {
        match self {
            Error::Api(e) => &e.errors,
            _ => &[],
        }
    }

    /// How long the server asked to wait (`Retry-After`).
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Error::Api(e) => e.retry_after,
            _ => None,
        }
    }

    /// The kind of API error, by status (`None` when there was no API error answer). A 409
    /// `confirm_required` ([`Error::ConfirmationRequired`]) is [`ErrorKind::Conflict`].
    pub fn kind(&self) -> Option<ErrorKind> {
        match self {
            Error::Api(e) => Some(e.kind),
            Error::ConfirmationRequired(_) => Some(ErrorKind::Conflict),
            _ => None,
        }
    }

    /// Whether this is an HTTP 409 conflict (including `confirm_required`).
    pub fn is_conflict(&self) -> bool {
        self.kind() == Some(ErrorKind::Conflict)
    }

    /// The confirmation request of a 409 `confirm_required` answer.
    pub fn confirmation(&self) -> Option<&ConfirmationRequired> {
        match self {
            Error::ConfirmationRequired(c) => Some(c),
            _ => None,
        }
    }

    /// The `confirm_token` of a 409 `confirm_required` answer: repeat the same call with it in
    /// params, and only once a person agreed to the summary.
    pub fn confirm_token(&self) -> Option<&str> {
        self.confirmation()
            .map(|c| c.confirm_token.as_str())
            .filter(|t| !t.is_empty())
    }
}

/// What kind of API error this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// 401: missing, wrong or revoked key.
    Authentication,
    /// 403: the key lacks a scope or the workspace role doesn't allow it.
    Permission,
    /// 404.
    NotFound,
    /// 409.
    Conflict,
    /// 400, 413, 415, 422: the request was refused as invalid.
    Validation,
    /// 402, or a 429 for a plan / daily / trial limit: waiting a moment won't help.
    Quota,
    /// 429 rate limit: retry after [`ApiError::retry_after`].
    RateLimit,
    /// 5xx.
    Server,
    /// Any other status.
    Other,
}

/// Quota and policy codes: limits, not short-term rate limits. Never retried.
pub(crate) const QUOTA_CODES: &[&str] = &[
    "daily_limit_reached",
    "plan_limit_reached",
    "trial_limit_reached",
    "allowance_exhausted",
    "insufficient_credits",
    "scheduled_limit_reached",
    "scheduled_storage_limit_reached",
    "upload_limit_reached",
    "fetch_limit_reached",
    "agent_subscribe_limit",
    "marketing_contact_limit",
];

impl ErrorKind {
    pub(crate) fn classify(status: u16, code: Option<&str>) -> Self {
        match status {
            401 => ErrorKind::Authentication,
            403 => ErrorKind::Permission,
            404 => ErrorKind::NotFound,
            409 => ErrorKind::Conflict,
            400 | 413 | 415 | 422 => ErrorKind::Validation,
            402 => ErrorKind::Quota,
            429 => match code {
                Some(c) if QUOTA_CODES.contains(&c) => ErrorKind::Quota,
                _ => ErrorKind::RateLimit,
            },
            500..=599 => ErrorKind::Server,
            _ => ErrorKind::Other,
        }
    }
}

/// An error answer from the API (RFC 9457 problem details).
#[derive(Clone)]
#[non_exhaustive]
pub struct ApiError {
    /// What kind of error.
    pub kind: ErrorKind,
    /// HTTP status.
    pub status: u16,
    /// Machine-readable `code` (e.g. `validation_error`, `rate_limited`).
    pub code: Option<String>,
    /// Human-readable message (`detail`, else `error`).
    pub message: String,
    /// Problem `title`.
    pub title: Option<String>,
    /// Problem `type` URI.
    pub type_uri: Option<String>,
    /// `X-Request-Id`, else the problem `instance`; quote it to support.
    pub request_id: Option<String>,
    /// How long the server asked to wait (`Retry-After`, seconds).
    pub retry_after: Option<Duration>,
    /// Per-field problems (`errors[]`: pointer, detail, code), when the server listed them.
    pub errors: Vec<FieldError>,
    /// The parsed error body, when it was JSON.
    pub body: Option<Value>,
}

impl ApiError {
    pub(crate) fn parse_field_errors(body: Option<&Value>) -> Vec<FieldError> {
        body.and_then(|b| b.get("errors"))
            .and_then(|e| e.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|e| e.is_object())
                    .map(|e| FieldError {
                        pointer: e.get("pointer").and_then(Value::as_str).unwrap_or_default().to_string(),
                        detail: e.get("detail").and_then(Value::as_str).unwrap_or_default().to_string(),
                        code: e.get("code").and_then(Value::as_str).map(str::to_string),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// One problem with one field of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// JSON pointer to the field, e.g. `#/to/1`.
    pub pointer: String,
    /// What's wrong.
    pub detail: String,
    /// Optional code.
    pub code: Option<String>,
}

impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The body as it came, except a `confirm_token`, which never goes into debug output.
        let body = self.body.as_ref().map(|b| {
            let mut b = b.clone();
            if let Some(obj) = b.as_object_mut() {
                if obj.contains_key("confirm_token") {
                    obj.insert("confirm_token".into(), Value::String("[redacted]".into()));
                }
            }
            b
        });
        f.debug_struct("ApiError")
            .field("kind", &self.kind)
            .field("status", &self.status)
            .field("code", &self.code)
            .field("message", &self.message)
            .field("title", &self.title)
            .field("type_uri", &self.type_uri)
            .field("request_id", &self.request_id)
            .field("retry_after", &self.retry_after)
            .field("errors", &self.errors)
            .field("body", &body)
            .finish()
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HTTP {}", self.status)?;
        if let Some(c) = &self.code {
            write!(f, " {c}")?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        if let Some(r) = &self.request_id {
            write!(f, " (request {r})")?;
        }
        Ok(())
    }
}

/// An action is waiting for a person's go-ahead: the 202 answer of a two-step operation
/// ([`crate::Confirmable::Pending`]) or the body of a 409 `confirm_required` error
/// ([`Error::ConfirmationRequired`]).
#[derive(Clone)]
#[non_exhaustive]
pub struct ConfirmationRequest {
    /// HTTP status (202, or 409 for the error).
    pub status: u16,
    /// `confirm_required` (also when the 202 answer leaves `code` out), or `held` for an
    /// action held for approval that names no code.
    pub code: String,
    /// Message from the server.
    pub message: String,
    /// What to do next.
    pub action_required: Option<String>,
    /// What will happen, line by line: show this to the person.
    pub summary: Vec<String>,
    /// Warnings to show with the summary.
    pub warnings: Vec<String>,
    /// Counts of what will be affected.
    pub counts: Option<Value>,
    /// Token to repeat the same call with, once the person agreed (single use, short-lived).
    /// Empty when the action is [`ConfirmationRequest::held`]: then there's nothing to repeat.
    pub confirm_token: String,
    /// `held: true`: the action waits for a person's approval in the Rampsend app (see
    /// [`ConfirmationRequest::review_url`]); nothing happened yet and no token can apply it.
    pub held: bool,
    /// Where a person reviews a held action.
    pub review_url: Option<String>,
    /// The id of a held action's approval request.
    pub approval_id: Option<String>,
    /// When the token stops working.
    pub expires_at: Option<String>,
    /// `X-Request-Id`.
    pub request_id: Option<String>,
    /// The full answer.
    pub body: Value,
}

/// The 409 `confirm_required` error payload (same shape as a 202 [`ConfirmationRequest`]).
pub type ConfirmationRequired = ConfirmationRequest;

impl fmt::Debug for ConfirmationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfirmationRequest")
            .field("status", &self.status)
            .field("code", &self.code)
            .field("held", &self.held)
            .field("summary", &self.summary)
            .field("warnings", &self.warnings)
            .field("confirm_token", &"[redacted]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl ConfirmationRequest {
    pub(crate) fn from_body(status: u16, body: Value, request_id: Option<String>) -> Self {
        let s = |k: &str| body.get(k).and_then(Value::as_str).map(str::to_string);
        let list = |k: &str| {
            body.get(k)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        let held = body.get("held").and_then(Value::as_bool) == Some(true);
        ConfirmationRequest {
            status,
            code: s("code").unwrap_or_else(|| if held { "held" } else { "confirm_required" }.into()),
            message: s("detail").or_else(|| s("error")).unwrap_or_default(),
            action_required: s("action_required"),
            summary: list("summary"),
            warnings: list("warnings"),
            counts: body.get("counts").cloned(),
            confirm_token: s("confirm_token").unwrap_or_default(),
            held,
            review_url: s("review_url"),
            approval_id: s("approval_id"),
            expires_at: s("expires_at"),
            request_id,
            body,
        }
    }
}
