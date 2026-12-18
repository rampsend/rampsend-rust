//! Client configuration.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::HeaderValue;
use reqwest::Url;

use crate::emails::BatchValidation;
use crate::error::Error;

/// The API's default base URL.
pub const DEFAULT_BASE_URL: &str = "https://app.rampsend.com/api/v1";
/// This crate's version, sent in the `User-Agent` header.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The API refuses JSON bodies over this many bytes; the client stops before sending them.
pub const MAX_REQUEST_BODY_BYTES: usize = 4_000_000;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_MAX_RETRIES: u32 = 2;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Retries never go past this many, whatever is configured.
pub(crate) const RETRY_CEILING: u32 = 5;

/// The Rampsend API client: `Rampsend::new(key)?` or [`Rampsend::from_env`]. Cheap to clone
/// (the connection pool is shared). Keep it on servers: an API key must never ship to a
/// browser or an app.
///
/// The API key is never printed: `Debug` shows only its prefix and last four characters.
#[derive(Clone)]
pub struct Rampsend {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) http: reqwest::Client,
    pub(crate) base_url: Url,
    pub(crate) auth: HeaderValue,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) key_hint: String,
    pub(crate) max_retries: u32,
    pub(crate) max_response_bytes: usize,
}

impl fmt::Debug for Rampsend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rampsend")
            .field("base_url", &self.inner.base_url.as_str())
            .field("api_key", &self.inner.key_hint)
            .field("max_retries", &self.inner.max_retries)
            .finish()
    }
}

impl Rampsend {
    /// A client with the given API key and default settings (base URL from
    /// `RAMPSEND_BASE_URL` when set).
    pub fn new(api_key: impl Into<String>) -> Result<Self, Error> {
        Self::builder().api_key(api_key).build()
    }

    /// A client with the key from the `RAMPSEND_API_KEY` environment variable (and the base
    /// URL from `RAMPSEND_BASE_URL` when set).
    pub fn from_env() -> Result<Self, Error> {
        Self::builder().build()
    }

    /// Starts a [`RampsendBuilder`] for custom settings.
    pub fn builder() -> RampsendBuilder {
        RampsendBuilder::default()
    }

    /// The base URL requests go to.
    pub fn base_url(&self) -> &str {
        self.inner.base_url.as_str()
    }
}

/// Settings for a [`Rampsend`] client.
#[derive(Default)]
pub struct RampsendBuilder {
    api_key: Option<String>,
    base_url: Option<String>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
    max_retries: Option<u32>,
    max_response_bytes: Option<usize>,
    proxy: Option<reqwest::Proxy>,
    no_proxy: bool,
    root_certificates: Vec<reqwest::Certificate>,
    headers: Vec<(String, String)>,
}

impl fmt::Debug for RampsendBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RampsendBuilder")
            .field("api_key", &self.api_key.as_deref().map(redact_key))
            .field("base_url", &self.base_url)
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .finish_non_exhaustive()
    }
}

impl RampsendBuilder {
    /// The API key (`rs_live_…`). Without one, `RAMPSEND_API_KEY` is read.
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// Overrides the base URL (else `RAMPSEND_BASE_URL`, else [`DEFAULT_BASE_URL`]). Must be
    /// `https://`; plain `http://` is accepted only for `localhost`, `127.0.0.1` and `[::1]`.
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// Total time allowed for one attempt (default 30 s).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Time allowed to open a connection (default 10 s).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// How many times a failed call may be retried when that's safe (default 2, 0 disables;
    /// capped at 5).
    pub fn max_retries(mut self, n: u32) -> Self {
        self.max_retries = Some(n);
        self
    }

    /// Largest response body accepted (default 32 MB).
    pub fn max_response_bytes(mut self, n: usize) -> Self {
        self.max_response_bytes = Some(n);
        self
    }

    /// Sends every request through this proxy. Without it the usual `HTTPS_PROXY` /
    /// `NO_PROXY` environment variables are honoured.
    pub fn proxy(mut self, proxy: reqwest::Proxy) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// Ignores proxy environment variables.
    pub fn no_proxy(mut self) -> Self {
        self.no_proxy = true;
        self
    }

    /// Trusts one more root certificate (e.g. a corporate TLS-inspecting proxy). Certificate
    /// checks can't be turned off.
    pub fn add_root_certificate(mut self, cert: reqwest::Certificate) -> Self {
        self.root_certificates.push(cert);
        self
    }

    /// Adds a header to every request (e.g. a tracing id). `Authorization`, `Content-Type`,
    /// `User-Agent` and the other headers the client manages can't be overridden, and line
    /// breaks are refused (checked by [`RampsendBuilder::build`]).
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Builds the client, checking the key, base URL and headers.
    pub fn build(self) -> Result<Rampsend, Error> {
        let key = match self.api_key {
            Some(k) => k,
            None => std::env::var("RAMPSEND_API_KEY")
                .map_err(|_| Error::Config("no API key: pass one or set RAMPSEND_API_KEY".into()))?,
        };
        validate_key(&key)?;
        let base_url = match self.base_url {
            Some(u) => u,
            None => std::env::var("RAMPSEND_BASE_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
        };
        let base_url = parse_base_url(&base_url)?;
        for (name, value) in &self.headers {
            crate::transport::check_extra_header(name, value)?;
        }

        let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| Error::Config("the API key contains characters that aren't allowed".into()))?;
        auth.set_sensitive(true);

        let user_agent = format!("rampsend-rust/{VERSION}");
        let mut http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout.unwrap_or(DEFAULT_TIMEOUT))
            .connect_timeout(self.connect_timeout.unwrap_or(CONNECT_TIMEOUT))
            .https_only(base_url.scheme() == "https")
            .user_agent(user_agent)
            .referer(false);
        if self.no_proxy {
            http = http.no_proxy();
        }
        if let Some(p) = self.proxy {
            http = http.proxy(p);
        }
        for c in self.root_certificates {
            http = http.add_root_certificate(c);
        }
        let http = http
            .build()
            .map_err(|e| Error::Config(format!("could not set up the HTTP client: {e}")))?;

        Ok(Rampsend {
            inner: Arc::new(Inner {
                http,
                base_url,
                auth,
                headers: self.headers,
                key_hint: redact_key(&key),
                max_retries: self.max_retries.unwrap_or(DEFAULT_MAX_RETRIES).min(RETRY_CEILING),
                max_response_bytes: self.max_response_bytes.unwrap_or(DEFAULT_MAX_RESPONSE_BYTES),
            }),
        })
    }
}

fn validate_key(key: &str) -> Result<(), Error> {
    if key.is_empty() {
        return Err(Error::Config("the API key is empty".into()));
    }
    if key.len() > 512 {
        return Err(Error::Config("the API key is too long".into()));
    }
    if key
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || !c.is_ascii())
    {
        return Err(Error::Config(
            "the API key contains whitespace, line breaks or other characters that aren't allowed".into(),
        ));
    }
    Ok(())
}

/// `rs_live_…abcd`: only a known prefix (`rs_live_`, `rs_test_`, else `rs_`) and, for long
/// enough keys, the last four characters. Nothing else of the key is ever shown.
pub(crate) fn redact_key(key: &str) -> String {
    let prefix = if key.starts_with("rs_live_") {
        "rs_live_"
    } else if key.starts_with("rs_test_") {
        "rs_test_"
    } else {
        "rs_"
    };
    if key.len() >= 20 && key.is_ascii() {
        format!("{prefix}…{}", &key[key.len() - 4..])
    } else {
        format!("{prefix}…")
    }
}

/// The local hosts plain `http://` is allowed for (tests and local development), exactly.
const LOCAL_HOSTS: &[&str] = &["localhost", "127.0.0.1", "[::1]"];

fn parse_base_url(raw: &str) -> Result<Url, Error> {
    let bad = |why: &str| Error::Config(format!("the base URL {why}"));
    // Checked before parsing: the URL parser would quietly drop tabs and line breaks, turn
    // backslashes into slashes and resolve dot segments.
    if raw.is_empty() || raw.len() > 2048 {
        return Err(bad("must be 1–2048 characters"));
    }
    if !raw.bytes().all(|b| (0x21..=0x7e).contains(&b)) || raw.contains('\\') {
        return Err(bad("must be printable ASCII without spaces or backslashes"));
    }
    let lower = raw.to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://").ok_or_else(|| bad("isn't a valid URL"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(bad("must not contain credentials"));
    }
    if raw.contains(['?', '#']) {
        return Err(bad("must not have a query or fragment"));
    }
    let raw_path = &rest[authority.len()..];
    if raw_path.split('/').any(|seg| {
        let s = seg.replace("%2e", ".");
        s == "." || s == ".."
    }) {
        return Err(bad("must not contain `.` or `..` path segments"));
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => {
            let end = v6.find(']').ok_or_else(|| bad("has an invalid host"))?;
            &authority[..end + 2]
        }
        None => authority.split(':').next().unwrap_or_default(),
    };
    let port = &authority[host.len()..];
    if !port.is_empty() {
        let digits = port.strip_prefix(':').ok_or_else(|| bad("has an invalid host"))?;
        let ok = !digits.is_empty()
            && digits.len() <= 5
            && digits.bytes().all(|b| b.is_ascii_digit())
            && digits.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p));
        if !ok {
            return Err(bad("must have a port between 1 and 65535"));
        }
    }
    match scheme {
        "https" => {}
        "http" if LOCAL_HOSTS.contains(&host) => {}
        "http" => {
            return Err(bad(
                "must use https (plain http only for localhost, 127.0.0.1 and [::1])",
            ))
        }
        _ => return Err(bad("must use https")),
    }
    if !valid_host(host) {
        return Err(bad("has an invalid host (a DNS name or an IP address)"));
    }

    let mut url = Url::parse(raw).map_err(|_| bad("isn't a valid URL"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("must not contain credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad("must not have a query or fragment"));
    }
    if url.host().is_none() || url.port() == Some(0) {
        return Err(bad("has no host"));
    }
    // The parser lowercases the scheme and host; nothing else may have changed.
    if url.scheme() != scheme {
        return Err(bad("isn't a valid URL"));
    }
    let trimmed = url.path().trim_end_matches('/').to_string();
    url.set_path(&trimmed);
    Ok(url)
}

/// A DNS name (letters, digits, hyphens; labels 1–63, at most 253 characters) or an IP
/// address (IPv4 dotted quad, or IPv6 in brackets). Already lowercased.
fn valid_host(host: &str) -> bool {
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return v6.parse::<std::net::Ipv6Addr>().is_ok();
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    let name = host.strip_suffix('.').unwrap_or(host);
    if name.is_empty() || name.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = name.split('.').collect();
    // An all-numeric last label would be read as an IP address in another form (`0x7f.1`).
    let numeric = |l: &str| {
        l.bytes().all(|b| b.is_ascii_digit())
            || l.strip_prefix("0x")
                .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    if labels.last().is_some_and(|l| numeric(l)) {
        return false;
    }
    labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Options for the calls made through one accessor
/// (`client.emails().with_options(RequestOptions::new()...).send(..)`).
#[derive(Clone, Default)]
pub struct RequestOptions {
    pub(crate) idempotency_key: Option<String>,
    pub(crate) batch_validation: Option<BatchValidation>,
    pub(crate) if_match: Option<String>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) max_retries: Option<u32>,
}

impl fmt::Debug for RequestOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestOptions")
            .field("idempotency_key", &self.idempotency_key)
            .field("batch_validation", &self.batch_validation)
            .field("if_match", &self.if_match)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            )
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .finish()
    }
}

impl RequestOptions {
    /// Default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Your own `Idempotency-Key` (1–255 printable ASCII characters, not starting with
    /// `flow:`). Only for operations that accept one; otherwise the call is refused.
    ///
    /// Use a fresh key per logical call: an accessor built with
    /// `with_options(RequestOptions::new().idempotency_key(..))` sends that same key on every
    /// call made through it, and the server answers repeats of a key with the first result.
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Adds a request header. `Authorization`, `Content-Type`, `User-Agent`, `Host` and the
    /// other headers the client manages can't be overridden; line breaks are refused.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Time allowed for each attempt of this call.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// How a batch is checked (`X-Batch-Validation`); only for `emails.batch.send`, other
    /// operations refuse it.
    pub fn batch_validation(mut self, validation: BatchValidation) -> Self {
        self.batch_validation = Some(validation);
        self
    }

    /// Only change the resource if it still has this version (`If-Match`, e.g. the
    /// `draft_updated_at` you read); only for operations that take it, others refuse it.
    pub fn if_match(mut self, value: impl Into<String>) -> Self {
        self.if_match = Some(value.into());
        self
    }

    /// Retries for this call (capped at 5).
    pub fn max_retries(mut self, n: u32) -> Self {
        self.max_retries = Some(n.min(RETRY_CEILING));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction() {
        assert_eq!(redact_key("rs_test_abcdefghijklmnopqrstuvwxyz1234"), "rs_test_…1234");
        assert_eq!(redact_key("rs_test_short"), "rs_test_…");
        assert_eq!(redact_key("plainkeywithoutprefix-xyz9"), "rs_…xyz9");
        // Only a known prefix is shown, never whatever comes before the second underscore.
        assert_eq!(redact_key("rs_secretpart_abcdefghijklmnop9876"), "rs_…9876");
        assert_eq!(redact_key("sk_abc_defghijklmnopqrstu1234"), "rs_…1234");
        assert_eq!(redact_key("rs_live_abcdefghijklmnopqrst0000"), "rs_live_…0000");
    }

    #[test]
    fn base_urls() {
        assert!(parse_base_url("https://app.rampsend.com/api/v1/").is_ok());
        assert!(parse_base_url("http://localhost:8080/api/v1").is_ok());
        assert!(parse_base_url("http://127.0.0.1:1").is_ok());
        assert!(parse_base_url("http://[::1]:1").is_ok());
        assert!(parse_base_url("http://example.com").is_err());
        assert!(parse_base_url("http://localhost.example.com").is_err());
        assert!(parse_base_url("ftp://example.com").is_err());
        assert!(parse_base_url("https://user:pw@example.com").is_err());
        assert!(parse_base_url("https://example.com/?a=1").is_err());
    }

    #[test]
    fn base_urls_are_strict() {
        let ok = |u: &str| parse_base_url(u).unwrap().to_string();
        assert_eq!(ok("HTTPS://App.Rampsend.COM/api/v1"), "https://app.rampsend.com/api/v1");
        assert_eq!(ok("HTTP://LOCALHOST:3000/api/v1/"), "http://localhost:3000/api/v1");
        assert!(parse_base_url("https://10.0.0.1:8443/api").is_ok());
        assert!(parse_base_url("https://[2001:db8::1]/api").is_ok());
        for bad in [
            "",
            "https://app.rampsend.com/api /v1",
            "https://app.rampsend.com\\@evil.com/api",
            "https://app.rampsend.com/api\r\n/v1",
            "https://app.rampsend.com/api\t/v1",
            "https://app.rampsend.com/api/v1?",
            "https://app.rampsend.com/api/v1#",
            "https://user@app.rampsend.com/api/v1",
            "https://app.rampsend.com:0/api",
            "https://app.rampsend.com:65536/api",
            "https://app.rampsend.com:/api",
            "https://app.rampsend.com:+443/api",
            "https://app.rampsend.com/api/../admin",
            "https://app.rampsend.com/api/./v1",
            "https://app.rampsend.com/api/%2e%2E/admin",
            "https://exa_mple.com/api",
            "https://-bad.example.com/api",
            "https://ex%41mple.com/api",
            "https://0x7f.1/api",
            "https://é.example.com/api",
            "http://localhost.example.com",
            "http://127.0.0.2:1",
            "http://2130706433:1",
            "http://[::2]:1",
            "http://0.0.0.0:1",
            "ws://app.rampsend.com",
            "app.rampsend.com/api",
        ] {
            assert!(parse_base_url(bad).is_err(), "{bad:?}");
        }
    }
}
