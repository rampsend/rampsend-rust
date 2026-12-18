//! Webhook signature verification (Standard Webhooks).
//!
//! Rampsend signs each delivery with HMAC-SHA256 over `"<webhook-id>.<webhook-timestamp>.<raw body>"`
//! using your endpoint's signing secret (`whsec_…`). Verify the **raw request body bytes**
//! exactly as received: never parse and re-serialize the JSON first, or the signature won't
//! match.
//!
//! ```no_run
//! # fn handle(body: &[u8], headers: &reqwest::header::HeaderMap) -> Result<(), rampsend::webhooks::WebhookVerificationError> {
//! let secret = std::env::var("RAMPSEND_WEBHOOK_SECRET").unwrap_or_default(); // whsec_…
//! // Fails unless the signature and timestamp check out.
//! let event = rampsend::webhooks::verify(body, headers, &secret)?;
//! println!("{} {:?}", event.id, event.event_type);
//! # Ok(())
//! # }
//! ```
//!
//! The payload is anything that is raw bytes or text (`&[u8]`, `&str`, `Vec<u8>`, …). A parsed
//! JSON value doesn't compile: re-serializing changes the bytes, so it could never verify.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Default accepted clock difference.
pub const DEFAULT_TOLERANCE: Duration = Duration::from_secs(300);
/// Default largest body accepted for verification.
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
/// Largest tolerance a [`Webhook`] accepts (1 hour).
pub const MAX_TOLERANCE: Duration = Duration::from_secs(3600);
/// Largest body limit a [`Webhook`] accepts (64 MB).
pub const MAX_BODY_BYTES_LIMIT: usize = 64 * 1024 * 1024;
/// At most this many signature entries are read from one header.
const MAX_SIGNATURES: usize = 20;

/// Why a webhook delivery was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WebhookVerificationError {
    /// The signing secret isn't a valid `whsec_…` value.
    #[error("the webhook signing secret is invalid")]
    InvalidSecret,
    /// A required header is missing or empty.
    #[error("missing or empty `{0}` header")]
    MissingHeader(&'static str),
    /// The timestamp isn't a whole number of seconds.
    #[error("the webhook timestamp is not a valid integer")]
    InvalidTimestamp,
    /// The timestamp is too far from the current time (replay protection).
    #[error("the webhook timestamp is outside the allowed tolerance")]
    TimestampOutOfTolerance,
    /// The signature header couldn't be read.
    #[error("the webhook signature header is malformed")]
    MalformedSignature,
    /// No signature matched.
    #[error("no webhook signature matched")]
    SignatureMismatch,
    /// The body is larger than the configured limit.
    #[error("the webhook body is larger than {limit} bytes")]
    PayloadTooLarge {
        /// The limit in bytes.
        limit: usize,
    },
    /// The verified body isn't a JSON object.
    #[error("the webhook body is not valid JSON: {0}")]
    InvalidPayload(String),
    /// A [`Webhook`] setting is out of range (tolerance 1 s – 1 hour, body limit 1 byte – 64 MB).
    #[error("invalid webhook verification setting: {0}")]
    InvalidOption(&'static str),
}

/// Case-insensitive header lookup over whatever your web framework gives you.
pub trait WebhookHeaders {
    /// The first value of header `name` (lower case), if present.
    fn header_value(&self, name: &str) -> Option<&str>;
}

impl WebhookHeaders for reqwest::header::HeaderMap {
    fn header_value(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(|v| v.to_str().ok())
    }
}

fn find<'a, K: AsRef<str> + 'a, V: AsRef<str> + 'a>(
    iter: impl IntoIterator<Item = (&'a K, &'a V)>,
    name: &str,
) -> Option<&'a str> {
    iter.into_iter()
        .find(|(k, _)| k.as_ref().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_ref())
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for HashMap<K, V> {
    fn header_value(&self, name: &str) -> Option<&str> {
        find(self.iter(), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for BTreeMap<K, V> {
    fn header_value(&self, name: &str) -> Option<&str> {
        find(self.iter(), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for [(K, V)] {
    fn header_value(&self, name: &str) -> Option<&str> {
        find(self.iter().map(|(k, v)| (k, v)), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for Vec<(K, V)> {
    fn header_value(&self, name: &str) -> Option<&str> {
        self.as_slice().header_value(name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>, const N: usize> WebhookHeaders for [(K, V); N] {
    fn header_value(&self, name: &str) -> Option<&str> {
        self.as_slice().header_value(name)
    }
}

/// A verified webhook delivery.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct WebhookEvent {
    /// `webhook-id`: unique per message; use it to skip duplicates.
    pub id: String,
    /// `webhook-timestamp` (Unix seconds).
    pub timestamp: i64,
    /// The event `type`, e.g. `email.delivered`.
    pub event_type: Option<String>,
    /// The event's `created_at`.
    pub created_at: Option<String>,
    /// The event's `data`.
    pub data: Value,
    /// The whole parsed body.
    pub payload: Value,
}

/// Verifies one delivery with the endpoint's signing secret (`whsec_…`) against the current
/// time, with the default 5-minute tolerance and 1 MB body limit, and returns the parsed event.
/// For other settings, or to verify many deliveries, build a [`Webhook`] once.
pub fn verify<P, H>(payload: &P, headers: &H, secret: &str) -> Result<WebhookEvent, WebhookVerificationError>
where
    P: AsRef<[u8]> + ?Sized,
    H: WebhookHeaders + ?Sized,
{
    Webhook::new(secret)?.verify(payload, headers)
}

/// Verifies webhook deliveries for one endpoint secret.
#[derive(Clone)]
pub struct Webhook {
    key: Vec<u8>,
    tolerance: Duration,
    max_body_bytes: usize,
}

impl fmt::Debug for Webhook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Webhook")
            .field("secret", &"[redacted]")
            .field("tolerance", &self.tolerance)
            .field("max_body_bytes", &self.max_body_bytes)
            .finish()
    }
}

impl Webhook {
    /// From the endpoint's signing secret (`whsec_` + base64).
    pub fn new(secret: &str) -> Result<Self, WebhookVerificationError> {
        let b64 = secret.trim().strip_prefix("whsec_").unwrap_or(secret.trim());
        let key = STANDARD
            .decode(b64)
            .or_else(|_| STANDARD_NO_PAD.decode(b64))
            .map_err(|_| WebhookVerificationError::InvalidSecret)?;
        if key.len() < 16 {
            return Err(WebhookVerificationError::InvalidSecret);
        }
        Ok(Webhook {
            key,
            tolerance: DEFAULT_TOLERANCE,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        })
    }

    /// Accepted clock difference, both directions (default 5 minutes). Must be more than 0 and
    /// at most [`MAX_TOLERANCE`] (1 hour), else [`WebhookVerificationError::InvalidOption`].
    pub fn tolerance(mut self, tolerance: Duration) -> Result<Self, WebhookVerificationError> {
        if tolerance.is_zero() || tolerance > MAX_TOLERANCE {
            return Err(WebhookVerificationError::InvalidOption(
                "the tolerance must be more than 0 and at most 3600 seconds",
            ));
        }
        self.tolerance = tolerance;
        Ok(self)
    }

    /// Largest body accepted (default 1 MB). Must be 1 to [`MAX_BODY_BYTES_LIMIT`] (64 MB), else
    /// [`WebhookVerificationError::InvalidOption`].
    pub fn max_body_bytes(mut self, n: usize) -> Result<Self, WebhookVerificationError> {
        if n == 0 || n > MAX_BODY_BYTES_LIMIT {
            return Err(WebhookVerificationError::InvalidOption(
                "the body limit must be between 1 byte and 64 MB",
            ));
        }
        self.max_body_bytes = n;
        Ok(self)
    }

    /// Verifies the signature and timestamp against the current time, then parses the body.
    pub fn verify<P, H>(&self, payload: &P, headers: &H) -> Result<WebhookEvent, WebhookVerificationError>
    where
        P: AsRef<[u8]> + ?Sized,
        H: WebhookHeaders + ?Sized,
    {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        self.verify_at(payload, headers, now)
    }

    /// Like [`Webhook::verify`] with an explicit current time (Unix seconds).
    pub fn verify_at<P, H>(&self, payload: &P, headers: &H, now: i64) -> Result<WebhookEvent, WebhookVerificationError>
    where
        P: AsRef<[u8]> + ?Sized,
        H: WebhookHeaders + ?Sized,
    {
        let payload = payload.as_ref();
        let (id, timestamp) = self.verify_signature_at(payload, headers, now)?;
        // serde's message can quote the body; only the position is reported.
        let value: Value = serde_json::from_slice(payload).map_err(|e| {
            WebhookVerificationError::InvalidPayload(format!("line {}, column {}", e.line(), e.column()))
        })?;
        if !value.is_object() {
            return Err(WebhookVerificationError::InvalidPayload(
                "expected a JSON object".into(),
            ));
        }
        Ok(WebhookEvent {
            id,
            timestamp,
            event_type: value.get("type").and_then(Value::as_str).map(str::to_string),
            created_at: value.get("created_at").and_then(Value::as_str).map(str::to_string),
            data: value.get("data").cloned().unwrap_or(Value::Null),
            payload: value,
        })
    }

    /// Checks only the signature and timestamp; returns `(webhook-id, timestamp)`.
    pub fn verify_signature_at<P, H>(
        &self,
        payload: &P,
        headers: &H,
        now: i64,
    ) -> Result<(String, i64), WebhookVerificationError>
    where
        P: AsRef<[u8]> + ?Sized,
        H: WebhookHeaders + ?Sized,
    {
        let payload = payload.as_ref();
        if payload.len() > self.max_body_bytes {
            return Err(WebhookVerificationError::PayloadTooLarge {
                limit: self.max_body_bytes,
            });
        }
        let id = non_empty(headers.header_value("webhook-id"))
            .ok_or(WebhookVerificationError::MissingHeader("webhook-id"))?;
        if id.len() > 256 || id.contains(['\r', '\n']) {
            return Err(WebhookVerificationError::MissingHeader("webhook-id"));
        }

        let (ts_raw, sigs): (&str, Vec<&str>) = match headers.header_value("webhook-signature") {
            Some(sig_header) => {
                let sig_header =
                    non_empty(Some(sig_header)).ok_or(WebhookVerificationError::MissingHeader("webhook-signature"))?;
                let ts = non_empty(headers.header_value("webhook-timestamp"))
                    .ok_or(WebhookVerificationError::MissingHeader("webhook-timestamp"))?;
                let entries = bounded_entries(sig_header.split(' '), 0)?;
                let sigs = entries.into_iter().filter_map(|s| s.strip_prefix("v1,")).collect();
                (ts, sigs)
            }
            None => {
                let rs = non_empty(headers.header_value("rampsend-signature"))
                    .ok_or(WebhookVerificationError::MissingHeader("webhook-signature"))?;
                let mut ts = None;
                let mut sigs = Vec::new();
                // `t=` + up to 20 `v1=` entries.
                for part in bounded_entries(rs.split(','), 1)? {
                    if let Some(t) = part.strip_prefix("t=") {
                        if ts.is_some() {
                            return Err(WebhookVerificationError::MalformedSignature);
                        }
                        ts = Some(t);
                    } else if let Some(s) = part.strip_prefix("v1=") {
                        sigs.push(s);
                    }
                }
                (ts.ok_or(WebhookVerificationError::MalformedSignature)?, sigs)
            }
        };

        let timestamp = parse_timestamp(ts_raw)?;
        if now.abs_diff(timestamp) > self.tolerance.as_secs() {
            return Err(WebhookVerificationError::TimestampOutOfTolerance);
        }
        if sigs.is_empty() || sigs.len() > MAX_SIGNATURES {
            return Err(WebhookVerificationError::MalformedSignature);
        }

        let mut mac = HmacSha256::new_from_slice(&self.key).map_err(|_| WebhookVerificationError::InvalidSecret)?;
        mac.update(id.as_bytes());
        mac.update(b".");
        mac.update(ts_raw.as_bytes());
        mac.update(b".");
        mac.update(payload);
        let expected = mac.finalize().into_bytes();

        let mut matched = subtle::Choice::from(0u8);
        for sig in sigs {
            if let Ok(bytes) = STANDARD.decode(sig) {
                if bytes.len() == expected.len() {
                    matched |= expected.as_slice().ct_eq(&bytes);
                }
            }
        }
        if bool::from(matched) {
            Ok((id.to_string(), timestamp))
        } else {
            Err(WebhookVerificationError::SignatureMismatch)
        }
    }
}

/// The non-empty entries of a signature header, refusing more than 20 (+ `extra`) without
/// reading the rest.
fn bounded_entries<'a>(
    parts: impl Iterator<Item = &'a str>,
    extra: usize,
) -> Result<Vec<&'a str>, WebhookVerificationError> {
    let mut out = Vec::new();
    for part in parts.map(str::trim).filter(|s| !s.is_empty()) {
        if out.len() == MAX_SIGNATURES + extra {
            return Err(WebhookVerificationError::MalformedSignature);
        }
        out.push(part);
    }
    Ok(out)
}

fn non_empty(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

fn parse_timestamp(raw: &str) -> Result<i64, WebhookVerificationError> {
    if raw.is_empty() || raw.len() > 15 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(WebhookVerificationError::InvalidTimestamp);
    }
    raw.parse::<i64>()
        .map_err(|_| WebhookVerificationError::InvalidTimestamp)
}
