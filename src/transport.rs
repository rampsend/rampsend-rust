//! Sending requests: headers, retries, error mapping, size limits.

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use reqwest::Url;

use crate::client::{Rampsend, RequestOptions, MAX_REQUEST_BODY_BYTES, RETRY_CEILING};
use crate::confirm::Confirmable;
use crate::error::{ApiError, ConfirmationRequest, Error, ErrorKind, QUOTA_CODES};

/// Static facts about one operation, from the manifest.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OpSpec {
    #[allow(dead_code)]
    pub name: &'static str,
    pub method: &'static str,
    /// Safe to repeat after a network error or 5xx (GET / PUT / DELETE, or idempotency key).
    pub retry_safe: bool,
    /// Takes an `Idempotency-Key`.
    pub idempotent: bool,
    /// Header options this operation takes: (manifest `sdk_name`, header name).
    pub header_options: &'static [(&'static str, &'static str)],
    /// The answer is text (`response_format: "text"`, CSV), not JSON.
    pub text: bool,
    /// Long poll: (query parameter with the wait in seconds, its default, its maximum).
    pub long_poll: Option<(&'static str, u64, u64)>,
    /// Paginated listings: the answer's array holding the items (manifest `pagination.items`,
    /// `data` on most lists). Decoded into [`crate::Page::data`].
    pub items: Option<&'static str>,
}

/// Extra time a long poll's attempt gets on top of the wait asked for.
const LONG_POLL_MARGIN: Duration = Duration::from_secs(15);

/// The per-attempt timeout of a long-poll operation: the wait asked for (the parameter, else
/// its default, clamped to its maximum) + 15 s. `None` for other operations.
pub(crate) fn long_poll_timeout(spec: &OpSpec, query: &[(String, String)]) -> Option<Duration> {
    let (param, default, max) = spec.long_poll?;
    let asked = query
        .iter()
        .rev()
        .find(|(k, _)| k == param)
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .map(|v| v.clamp(0, max as i64) as u64)
        .unwrap_or(default)
        .min(max);
    Some(Duration::from_secs(asked) + LONG_POLL_MARGIN)
}

const BACKOFF_BASE: Duration = Duration::from_millis(500);
const BACKOFF_CAP: Duration = Duration::from_secs(8);
/// A `Retry-After` longer than this ends the retries.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// The only codes retried whatever the operation (when `Retry-After` is absent or ≤ 60 s).
const RETRY_CODES: &[&str] = &[
    "rate_limited",
    "recipient_rate_limited",
    "service_unavailable",
    "idempotency_conflict",
];

/// Headers the client manages; callers can't set them through extra headers.
const RESERVED_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "te",
    "upgrade",
    "trailer",
    "keep-alive",
    "idempotency-key",
    "accept",
    "user-agent",
    "x-batch-validation",
    "if-match",
];

/// The request URL: base path + `path`, then the query pairs in order (a repeated name is sent
/// as repeated parameters; `name[key]` pairs are deepObject entries).
pub(crate) fn build_url(base: &Url, path: &str, query: &[(String, String)]) -> Result<Url, Error> {
    let mut url = base.clone();
    let full_path = format!("{}{}", base.path().trim_end_matches('/'), path);
    url.set_path(&full_path);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in query {
            pairs.append_pair(k, v);
        }
    }
    // The URL parser normalises paths (`/../`, `/./`); the encoded path values can't contain
    // them, and this check makes sure nothing collapsed: the path sent is exactly base + path.
    if url.path() != full_path {
        return Err(Error::InvalidArgument(
            "the request path would not be sent as built".into(),
        ));
    }
    if url.origin() != base.origin() || url.scheme() != base.scheme() {
        // Defensive: the path can never change the host, but never send the key elsewhere.
        return Err(Error::InvalidArgument("the request URL left the API host".into()));
    }
    Ok(url)
}

/// Whether an error answer may be retried (§6.6 of the SDK conventions).
pub(crate) fn should_retry(status: u16, code: Option<&str>, retry_after: Option<Duration>, retry_safe: bool) -> bool {
    if retry_after.is_some_and(|d| d > MAX_RETRY_AFTER) {
        return false;
    }
    match code {
        Some(c) if RETRY_CODES.contains(&c) => true,
        Some(c) if QUOTA_CODES.contains(&c) => false,
        _ => status >= 500 && retry_safe,
    }
}

impl Rampsend {
    /// A JSON operation. A 2xx `confirm_required` body (which only two-step operations should
    /// answer) is surfaced as [`Error::ConfirmationRequired`], never decoded as a success.
    pub(crate) async fn execute<B, R>(
        &self,
        spec: &OpSpec,
        path: String,
        query: Vec<(String, String)>,
        body: Option<&B>,
        opts: &RequestOptions,
    ) -> Result<R, Error>
    where
        B: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        let ok = self.send_raw(spec, path, query, body, opts).await?;
        // A 2xx asking for a confirmation (or held for a person's approval) is never a success.
        if let Some(v) = confirm_body(&ok.bytes).or_else(|| pending_body(&ok.bytes)) {
            return Err(Error::ConfirmationRequired(Box::new(ConfirmationRequest::from_body(
                ok.status,
                v,
                ok.request_id,
            ))));
        }
        match spec.items {
            Some(items) if items != "data" => decode_page(&ok.bytes, items),
            _ => decode(&ok.bytes),
        }
    }

    /// A two-step operation: a 2xx answer carrying a `confirm_token` is
    /// [`Confirmable::Pending`]; anything else is decoded as the result.
    pub(crate) async fn execute_confirmable<B, R>(
        &self,
        spec: &OpSpec,
        path: String,
        query: Vec<(String, String)>,
        body: Option<&B>,
        opts: &RequestOptions,
    ) -> Result<Confirmable<R>, Error>
    where
        B: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        let ok = self.send_raw(spec, path, query, body, opts).await?;
        if let Some(v) = pending_body(&ok.bytes).or_else(|| confirm_body(&ok.bytes)) {
            return Ok(Confirmable::Pending(Box::new(ConfirmationRequest::from_body(
                ok.status,
                v,
                ok.request_id,
            ))));
        }
        decode(&ok.bytes).map(Confirmable::Done)
    }

    /// A text operation (CSV): the body as a string. Errors are still JSON problems.
    pub(crate) async fn execute_text<B>(
        &self,
        spec: &OpSpec,
        path: String,
        query: Vec<(String, String)>,
        body: Option<&B>,
        opts: &RequestOptions,
    ) -> Result<String, Error>
    where
        B: Serialize + ?Sized,
    {
        let ok = self.send_raw(spec, path, query, body, opts).await?;
        // The text itself never goes into the error (it may hold personal data).
        String::from_utf8(ok.bytes)
            .map_err(|e| Error::Decode(format!("the answer is not UTF-8 text: {}", e.utf8_error())))
    }

    /// Sends the request with retries; the bytes of a 2xx answer, else the error.
    async fn send_raw<B>(
        &self,
        spec: &OpSpec,
        path: String,
        query: Vec<(String, String)>,
        body: Option<&B>,
        opts: &RequestOptions,
    ) -> Result<Success, Error>
    where
        B: Serialize + ?Sized,
    {
        let inner = &self.inner;
        let attempt_timeout = opts.timeout.or_else(|| long_poll_timeout(spec, &query));
        let url = build_url(&inner.base_url, &path, &query)?;

        let body_bytes = match body {
            Some(b) => {
                let bytes = serde_json::to_vec(b)
                    .map_err(|e| Error::InvalidArgument(format!("could not encode the request body: {e}")))?;
                if bytes.len() > MAX_REQUEST_BODY_BYTES {
                    return Err(Error::RequestTooLarge {
                        size: bytes.len(),
                        limit: MAX_REQUEST_BODY_BYTES,
                    });
                }
                Some(bytes)
            }
            None => None,
        };

        let mut headers = HeaderMap::new();
        for (name, value) in &inner.headers {
            insert_header(&mut headers, name, value, true)?;
        }
        for (name, value) in &opts.headers {
            insert_header(&mut headers, name, value, true)?;
        }
        if let Some(v) = opts.batch_validation {
            insert_header(
                &mut headers,
                header_option(spec, "batchValidation", "batch_validation")?,
                v.as_str(),
                false,
            )?;
        }
        if let Some(v) = &opts.if_match {
            insert_header(&mut headers, header_option(spec, "ifMatch", "if_match")?, v, false)?;
        }
        // Checked whatever the operation, so a bad key is reported the same way everywhere.
        if let Some(k) = &opts.idempotency_key {
            validate_idempotency_key(k)?;
        }
        headers.insert(AUTHORIZATION, inner.auth.clone());
        headers.insert(
            ACCEPT,
            HeaderValue::from_static(if spec.text { "text/csv" } else { "application/json" }),
        );
        if body_bytes.is_some() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }

        let idempotency_key = if spec.idempotent {
            let key = match &opts.idempotency_key {
                Some(k) => k.clone(),
                None => uuid::Uuid::new_v4().to_string(),
            };
            headers.insert(
                HeaderName::from_static("idempotency-key"),
                HeaderValue::from_str(&key).map_err(|_| Error::InvalidArgument("invalid idempotency key".into()))?,
            );
            Some(key)
        } else {
            if opts.idempotency_key.is_some() {
                return Err(Error::InvalidArgument(
                    "this operation doesn't accept an idempotency key".into(),
                ));
            }
            None
        };
        let retry_safe = spec.retry_safe || idempotency_key.is_some();
        let max_retries = opts.max_retries.unwrap_or(inner.max_retries).min(RETRY_CEILING);
        let method = Method::from_bytes(spec.method.as_bytes())
            .map_err(|_| Error::InvalidArgument("invalid HTTP method".into()))?;

        let mut attempt: u32 = 0;
        loop {
            let mut rb = inner.http.request(method.clone(), url.clone()).headers(headers.clone());
            if let Some(b) = &body_bytes {
                rb = rb.body(b.clone());
            }
            if let Some(t) = attempt_timeout {
                rb = rb.timeout(t);
            }

            let resp = match rb.send().await {
                Ok(r) => r,
                Err(e) => {
                    let err = transport_error(e);
                    if retry_safe && attempt < max_retries {
                        tokio::time::sleep(backoff(attempt)).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(err);
                }
            };

            let status = resp.status().as_u16();
            let request_id = resp
                .headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .filter(|s| s.len() <= 200 && s.bytes().all(|b| (0x21..=0x7e).contains(&b)))
                .map(str::to_string);
            let retry_after_header = parse_retry_after(resp.headers());
            let retry_after = retry_after_header.unwrap_or(None);

            if (300..400).contains(&status) {
                return Err(Error::Redirect { status });
            }

            let bytes = match read_capped(resp, inner.max_response_bytes).await {
                Ok(b) => b,
                Err(ReadError::TooLarge) => {
                    if (200..300).contains(&status) {
                        return Err(Error::ResponseTooLarge {
                            limit: inner.max_response_bytes,
                        });
                    }
                    // An oversized error answer is never retried: the transfer was cut, nothing
                    // in it was read, and repeating the call would only fetch it again.
                    return Err(Error::Api(Box::new(build_api_error(
                        status,
                        None,
                        None,
                        request_id,
                        retry_after,
                        b"",
                        Some("the error answer was larger than the response size limit"),
                    ))));
                }
                Err(ReadError::Io(e)) => {
                    if retry_safe && attempt < max_retries {
                        tokio::time::sleep(backoff(attempt)).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(e);
                }
            };

            if (200..300).contains(&status) {
                return Ok(Success {
                    status,
                    request_id,
                    bytes,
                });
            }

            let parsed: Option<Value> = serde_json::from_slice(&bytes).ok().filter(Value::is_object);
            let mut code = parsed
                .as_ref()
                .and_then(|v| v.get("code"))
                .and_then(Value::as_str)
                .map(str::to_string);
            // A 503 without a code (e.g. from something in front of the API) is reported as
            // `service_unavailable`, but only retried when the call is safe to repeat: nobody
            // said the request wasn't applied.
            let code_from_server = code.is_some();
            if code.is_none() && status == 503 {
                code = Some("service_unavailable".into());
            }

            // A 409 asking for a confirmation; also one that carries a `confirm_token` under
            // another code, so the token is never left in an ordinary error's body.
            let has_token = parsed
                .as_ref()
                .and_then(|v| v.get("confirm_token"))
                .and_then(Value::as_str)
                .is_some_and(|t| !t.is_empty());
            if status == 409 && (code.as_deref() == Some("confirm_required") || has_token) {
                if let Some(v) = parsed {
                    return Err(Error::ConfirmationRequired(Box::new(ConfirmationRequest::from_body(
                        status, v, request_id,
                    ))));
                }
            }

            let retry_code = if code_from_server { code.as_deref() } else { None };
            if attempt < max_retries
                && retry_after_header.is_ok()
                && should_retry(status, retry_code, retry_after, retry_safe)
            {
                tokio::time::sleep(retry_after.unwrap_or_else(|| backoff(attempt))).await;
                attempt += 1;
                continue;
            }

            return Err(Error::Api(Box::new(build_api_error(
                status,
                code,
                parsed,
                request_id,
                retry_after,
                &bytes,
                None,
            ))));
        }
    }
}

fn header_option(spec: &OpSpec, sdk_name: &str, option: &str) -> Result<&'static str, Error> {
    spec.header_options
        .iter()
        .find(|(s, _)| *s == sdk_name)
        .map(|(_, h)| *h)
        .ok_or_else(|| Error::InvalidArgument(format!("this operation doesn't accept the `{option}` option")))
}

/// A 2xx answer.
struct Success {
    status: u16,
    request_id: Option<String>,
    bytes: Vec<u8>,
}

/// A two-step answer waiting for a go-ahead: an object marked `held: true` (a person must
/// approve it in the app), or one with a non-empty `confirm_token` that isn't marked
/// `confirmed: true`.
fn pending_body(bytes: &[u8]) -> Option<Value> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    if !v.is_object() {
        return None;
    }
    if v.get("held").and_then(Value::as_bool) == Some(true) {
        return Some(v);
    }
    let token = v.get("confirm_token").and_then(Value::as_str)?;
    if token.is_empty() || v.get("confirmed").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    Some(v)
}

fn confirm_body(bytes: &[u8]) -> Option<Value> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    if v.get("code").and_then(Value::as_str) == Some("confirm_required") {
        Some(v)
    } else {
        None
    }
}

fn build_api_error(
    status: u16,
    code: Option<String>,
    parsed: Option<Value>,
    request_id: Option<String>,
    retry_after: Option<Duration>,
    raw: &[u8],
    fallback: Option<&str>,
) -> ApiError {
    let s = |k: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let message = s("detail")
        .or_else(|| s("error"))
        .or_else(|| s("title"))
        .unwrap_or_else(|| {
            if let Some(f) = fallback {
                f.to_string()
            } else if parsed.is_none() && !raw.is_empty() {
                format!("unexpected non-JSON error answer ({} bytes)", raw.len())
            } else {
                String::new()
            }
        });
    ApiError {
        kind: ErrorKind::classify(status, code.as_deref()),
        status,
        message,
        title: s("title"),
        type_uri: s("type"),
        request_id: request_id.or_else(|| s("instance")),
        retry_after,
        code,
        errors: ApiError::parse_field_errors(parsed.as_ref()),
        body: parsed,
    }
}

fn decode<R: DeserializeOwned>(bytes: &[u8]) -> Result<R, Error> {
    let trimmed = bytes.iter().all(u8::is_ascii_whitespace);
    if trimmed {
        return serde_json::from_slice(b"null")
            .or_else(|_| serde_json::from_slice(b"{}"))
            .map_err(|e| decode_error(&e));
    }
    serde_json::from_slice(bytes).map_err(|e| decode_error(&e))
}

/// A page whose items sit under another key than `data` (manifest `pagination.items`): that
/// array becomes [`crate::Page::data`]; a `data` field the answer also has is dropped.
fn decode_page<R: DeserializeOwned>(bytes: &[u8], items: &str) -> Result<R, Error> {
    let mut v: Value = serde_json::from_slice(bytes).map_err(|e| decode_error(&e))?;
    let Some(obj) = v.as_object_mut() else {
        return Err(Error::Decode("the answer doesn't have the expected shape".into()));
    };
    let list = obj.remove(items).unwrap_or_else(|| Value::Array(Vec::new()));
    obj.insert("data".into(), list);
    serde_json::from_value(v).map_err(|e| decode_error(&e))
}

/// A decode error without the answer's content: serde's own message can quote values from the
/// body (addresses, names), and error messages end up in logs.
fn decode_error(e: &serde_json::Error) -> Error {
    use serde_json::error::Category;
    let what = match e.classify() {
        Category::Io => "could not read the answer",
        Category::Syntax => "the answer is not valid JSON",
        Category::Data => "the answer doesn't have the expected shape",
        Category::Eof => "the answer ended early",
    };
    Error::Decode(format!("{what} (line {}, column {})", e.line(), e.column()))
}

enum ReadError {
    TooLarge,
    Io(Error),
}

async fn read_capped(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, ReadError> {
    if let Some(len) = resp.content_length() {
        if len > cap as u64 {
            return Err(ReadError::TooLarge);
        }
    }
    let mut out = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if out.len() + chunk.len() > cap {
                    return Err(ReadError::TooLarge);
                }
                out.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(out),
            Err(e) => return Err(ReadError::Io(transport_error(e))),
        }
    }
}

fn transport_error(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        return Error::Timeout;
    }
    // Without the URL: query strings can carry addresses.
    let e = e.without_url();
    let mut msg = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    Error::Connection(msg)
}

/// `Retry-After` in seconds: `Ok(None)` when absent, `Err(())` when present but not a number of
/// seconds this client reads (an HTTP date, a huge value, garbage). An unreadable value never
/// leads to a retry: only an absent or short `Retry-After` does.
fn parse_retry_after(headers: &HeaderMap) -> Result<Option<Duration>, ()> {
    let Some(raw) = headers.get("retry-after") else {
        return Ok(None);
    };
    let v = raw.to_str().map_err(|_| ())?.trim();
    if v.is_empty() || v.len() > 10 || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    v.parse::<u64>().map(|n| Some(Duration::from_secs(n))).map_err(|_| ())
}

/// Exponential back-off with full jitter: random in [0, min(8 s, 0.5 s × 2^attempt)].
fn backoff(attempt: u32) -> Duration {
    let ceiling = BACKOFF_BASE
        .checked_mul(1u32 << attempt.min(16))
        .unwrap_or(BACKOFF_CAP)
        .min(BACKOFF_CAP);
    let r = (uuid::Uuid::new_v4().as_u128() >> 64) as u64;
    let frac = (r >> 11) as f64 / (1u64 << 53) as f64;
    ceiling.mul_f64(frac)
}

/// Longest header value (and name) the client sends.
pub(crate) const MAX_HEADER_BYTES: usize = 8 * 1024;

/// A header value: printable ASCII, spaces and tabs, at most 8 KB.
pub(crate) fn check_header_value(name: &str, value: &str) -> Result<(), Error> {
    if value.len() > MAX_HEADER_BYTES {
        return Err(Error::InvalidArgument(format!(
            "the value of header `{name}` is over {MAX_HEADER_BYTES} bytes"
        )));
    }
    if !value.bytes().all(|b| b == b'\t' || (0x20..=0x7e).contains(&b)) {
        return Err(Error::InvalidArgument(format!(
            "the value of header `{name}` must be printable ASCII (line breaks and control characters are refused)"
        )));
    }
    Ok(())
}

/// Checks one caller-supplied header (client-wide or per call).
pub(crate) fn check_extra_header(name: &str, value: &str) -> Result<(), Error> {
    if name.is_empty() || name.len() > 256 || !name.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(Error::InvalidArgument("invalid header name".into()));
    }
    check_header_value(name, value)?;
    let lower = name.to_ascii_lowercase();
    if RESERVED_HEADERS.contains(&lower.as_str()) {
        return Err(Error::InvalidArgument(format!(
            "the `{name}` header is set by the client and can't be overridden"
        )));
    }
    HeaderName::from_bytes(lower.as_bytes())
        .map_err(|_| Error::InvalidArgument(format!("invalid header name `{name}`")))?;
    HeaderValue::from_str(value).map_err(|_| Error::InvalidArgument(format!("invalid value for header `{name}`")))?;
    Ok(())
}

fn insert_header(headers: &mut HeaderMap, name: &str, value: &str, caller: bool) -> Result<(), Error> {
    if caller {
        check_extra_header(name, value)?;
    } else {
        check_header_value(name, value)?;
    }
    let lower = name.to_ascii_lowercase();
    let hn = HeaderName::from_bytes(lower.as_bytes())
        .map_err(|_| Error::InvalidArgument(format!("invalid header name `{name}`")))?;
    let hv = HeaderValue::from_str(value)
        .map_err(|_| Error::InvalidArgument(format!("invalid value for header `{name}`")))?;
    headers.insert(hn, hv);
    Ok(())
}

pub(crate) fn validate_idempotency_key(key: &str) -> Result<(), Error> {
    let ok = !key.is_empty()
        && key.len() <= 255
        && key.bytes().all(|b| (0x20..=0x7e).contains(&b))
        && !key.starts_with(' ')
        && !key.ends_with(' ')
        && !key.starts_with("flow:");
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidArgument(
            "idempotency keys are 1–255 printable ASCII characters, without leading or trailing spaces, \
             and can't start with `flow:`"
                .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotency_keys() {
        assert!(validate_idempotency_key("order-123").is_ok());
        assert!(validate_idempotency_key(&"a".repeat(255)).is_ok());
        assert!(validate_idempotency_key(&"a".repeat(256)).is_err());
        assert!(validate_idempotency_key("").is_err());
        assert!(validate_idempotency_key(" a").is_err());
        assert!(validate_idempotency_key("a ").is_err());
        assert!(validate_idempotency_key("flow:x").is_err());
        assert!(validate_idempotency_key("a\nb").is_err());
        assert!(validate_idempotency_key("ü").is_err());
    }

    #[test]
    fn backoff_is_bounded() {
        for a in 0..40 {
            assert!(backoff(a) <= BACKOFF_CAP);
        }
        assert!(backoff(0) <= Duration::from_millis(500));
    }

    #[test]
    fn retry_policy() {
        let none = None;
        let short = Some(Duration::from_secs(60));
        let long = Some(Duration::from_secs(61));
        for code in [
            "rate_limited",
            "recipient_rate_limited",
            "service_unavailable",
            "idempotency_conflict",
        ] {
            assert!(should_retry(429, Some(code), none, false), "{code}");
            assert!(should_retry(429, Some(code), short, false), "{code}");
            assert!(!should_retry(429, Some(code), long, true), "{code}");
        }
        for code in crate::error::QUOTA_CODES {
            assert!(!should_retry(429, Some(code), none, true), "{code}");
            assert!(!should_retry(503, Some(code), none, true), "{code}");
        }
        assert!(should_retry(500, Some("internal_error"), none, true));
        assert!(!should_retry(500, Some("internal_error"), none, false));
        assert!(should_retry(502, None, none, true));
        assert!(!should_retry(504, None, none, false));
        assert!(!should_retry(500, Some("internal_error"), long, true));
        for status in [400, 401, 403, 404, 409, 413, 422, 429] {
            assert!(!should_retry(status, Some("whatever"), none, true), "{status}");
            assert!(!should_retry(status, None, none, true), "{status}");
        }
    }

    #[test]
    fn long_poll_timeouts() {
        let spec = OpSpec {
            name: "inboxes.waitForMessages",
            method: "GET",
            retry_safe: true,
            idempotent: false,
            header_options: &[],
            text: false,
            long_poll: Some(("timeout", 25, 50)),
            items: None,
        };
        let q = |v: &str| vec![("timeout".to_string(), v.to_string())];
        assert_eq!(long_poll_timeout(&spec, &[]), Some(Duration::from_secs(40)));
        assert_eq!(long_poll_timeout(&spec, &q("5")), Some(Duration::from_secs(20)));
        assert_eq!(long_poll_timeout(&spec, &q("50")), Some(Duration::from_secs(65)));
        assert_eq!(long_poll_timeout(&spec, &q("9999")), Some(Duration::from_secs(65)));
        assert_eq!(long_poll_timeout(&spec, &q("-3")), Some(Duration::from_secs(15)));
        assert_eq!(long_poll_timeout(&spec, &q("x")), Some(Duration::from_secs(40)));
        let plain = OpSpec {
            long_poll: None,
            ..spec
        };
        assert_eq!(long_poll_timeout(&plain, &q("5")), None);
    }

    #[test]
    fn decode_errors_never_quote_the_answer() {
        let err = decode::<std::collections::BTreeMap<String, u64>>(br#"{"a":"ada@example.com"}"#).unwrap_err();
        assert!(!err.to_string().contains("ada@example.com"), "{err}");
        assert!(err.to_string().contains("expected shape"), "{err}");
    }

    #[test]
    fn pending_detection() {
        assert!(pending_body(br#"{"confirm_token":"t","summary":[]}"#).is_some());
        assert!(pending_body(br#"{"confirm_token":"t","confirmed":true}"#).is_none());
        assert!(pending_body(br#"{"confirm_token":""}"#).is_none());
        assert!(pending_body(br#"{"id":"x"}"#).is_none());
        assert!(pending_body(b"not json").is_none());
        // Held for a person's approval: pending, even without a token.
        assert!(pending_body(br#"{"held":true,"status":"pending_approval","approval_id":"a"}"#).is_some());
        assert!(pending_body(br#"{"held":false,"id":"x"}"#).is_none());
        assert!(pending_body(br#"["confirm_token"]"#).is_none());
    }

    #[test]
    fn request_urls_are_exactly_base_plus_path() {
        let base = Url::parse("https://app.rampsend.com/api/v1").unwrap();
        let url = build_url(&base, "/emails/a%2Fb", &[]).unwrap();
        assert_eq!(url.as_str(), "https://app.rampsend.com/api/v1/emails/a%2Fb");
        // Anything the URL parser would collapse or reinterpret is refused, never sent.
        for path in [
            "/emails/../admin",
            "/emails/./x",
            "/emails/%2e%2e/admin",
            "/a/%2E/b",
            "/a\\b",
        ] {
            assert!(build_url(&base, path, &[]).is_err(), "{path}");
        }
    }

    #[test]
    fn header_value_rules() {
        assert!(check_header_value("x", "a b\tc~").is_ok());
        assert!(check_header_value("x", &"a".repeat(MAX_HEADER_BYTES)).is_ok());
        assert!(check_header_value("x", &"a".repeat(MAX_HEADER_BYTES + 1)).is_err());
        for bad in ["é", "\u{7f}", "\r", "\n", "\0", "\u{1b}"] {
            assert!(check_header_value("x", bad).is_err(), "{bad:?}");
        }
        for name in ["", "a b", "a:b", "é", "a\nb"] {
            assert!(check_extra_header(name, "v").is_err(), "{name:?}");
        }
    }

    #[test]
    fn retry_after_parsing() {
        let mut h = HeaderMap::new();
        assert_eq!(parse_retry_after(&h), Ok(None));
        h.insert("retry-after", HeaderValue::from_static("3"));
        assert_eq!(parse_retry_after(&h), Ok(Some(Duration::from_secs(3))));
        // Present but unreadable: never treated as "absent" (which would allow a retry).
        h.insert("retry-after", HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"));
        assert_eq!(parse_retry_after(&h), Err(()));
        h.insert("retry-after", HeaderValue::from_static("99999999999"));
        assert_eq!(parse_retry_after(&h), Err(()));
        h.insert("retry-after", HeaderValue::from_static("-1"));
        assert_eq!(parse_retry_after(&h), Err(()));
    }
}
