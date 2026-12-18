# Rampsend for Rust

The official Rust client for the [Rampsend](https://rampsend.com) API: send transactional and
marketing email, manage profiles, lists, segments, automations, inboxes, domains and webhooks,
and read analytics. Async, typed, and careful with your API key.

> Generated from API version `rampsend::API_VERSION`.

## Install

```toml
[dependencies]
rampsend = "0.1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Minimum supported Rust version: **1.85** (the library; the test suite's mock server needs a
recent stable). On older toolchains resolve with
`CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update` so Cargo picks dependency
versions that support your compiler.

## Quick start

```rust,no_run
use rampsend::{Rampsend, SendEmail};

#[tokio::main]
async fn main() -> Result<(), rampsend::Error> {
    let client = Rampsend::from_env()?; // reads RAMPSEND_API_KEY
    let email = SendEmail::new("Acme <billing@acme.com>", "ada@example.com", "Your receipt")
        .html("<p>Thanks for your order.</p>");
    let sent = client.emails().send(&email).await?;
    println!("{:?} {:?}", sent.id, sent.status);
    Ok(())
}
```

More in [`examples/`](examples): `send-email`, `batch`, `webhook-verify`
(`RAMPSEND_API_KEY=rs_test_... cargo run --example send-email`).

## Authentication

Create an API key in Rampsend (Developers → API keys); keys look like `rs_live_…`. Pass it to
`Rampsend::new(key)`, or set `RAMPSEND_API_KEY` and use `Rampsend::from_env()`. Keep keys on
servers: never ship one in a browser bundle, a mobile app or a desktop app.

```rust,no_run
# use std::time::Duration;
use rampsend::Rampsend;

let client = Rampsend::builder()
    .api_key(std::env::var("RAMPSEND_API_KEY").unwrap_or_default()) // else RAMPSEND_API_KEY
    .base_url("https://app.rampsend.com/api/v1") // else RAMPSEND_BASE_URL, else this default
    .timeout(Duration::from_secs(30))             // per attempt, default 30 s
    .connect_timeout(Duration::from_secs(10))     // default 10 s
    .max_retries(2)                               // default 2, 0 disables, capped at 5
    .max_response_bytes(32 * 1024 * 1024)         // default 32 MB
    .header("X-Trace-Id", "abc123")               // sent with every request
    .build()?;
# Ok::<(), rampsend::Error>(())
```

Extra headers can't replace `Authorization`, `Content-Type`, `User-Agent` or the other headers
the client manages. Proxies: `HTTPS_PROXY` / `NO_PROXY` are honoured, or use
`.proxy(reqwest::Proxy::https(..)?)` / `.no_proxy()`. A private root CA (e.g. a TLS-inspecting
corporate proxy) can be added with `.add_root_certificate(..)`.

Per call, wrap the accessor: `client.emails().with_options(RequestOptions::new()...)` with
`idempotency_key`, `timeout`, `max_retries`, `header`, and the header options some operations
take (`batch_validation` for `emails.batch.send`, `if_match` for `automations.saveDraft`; any
other operation refuses them rather than ignoring them).

## Sending

`to` (and `cc`, `bcc`, `reply_to`) take one address or a list:
`SendEmail::new(from, vec!["a@example.com", "b@example.com"], subject)`.

```rust,no_run
# use rampsend::*;
# async fn f(client: Rampsend) -> Result<(), Error> {
// Batch: up to 100 emails in one call.
let batch = vec![
    BatchEmail::new("a@acme.com", "x@example.com", "Hi").text("Hello"),
    BatchEmail::new("a@acme.com", "y@example.com", "Hi").text("Hello"),
];
let res = client
    .emails()
    .batch()
    .with_options(RequestOptions::new().batch_validation(BatchValidation::Permissive))
    .send(&batch)
    .await?;
println!("{} sent, {:?} refused", res.data.iter().flatten().count(), res.errors);

// Attachments: small files inline, larger ones uploaded first.
let small = Attachment::from_bytes("invoice.pdf", b"%PDF-1.7 ...");
let upload = client
    .emails()
    .attachments()
    .create(&EmailsAttachmentsCreateRequest::new("report.pdf", "application/pdf", 8_000_000))
    .await?;
// PUT the file to upload.upload_url with upload.upload_headers, then:
let email = SendEmail::new("a@acme.com", "x@example.com", "Your files")
    .text("Attached.")
    .add_attachment(small)
    .add_attachment(Attachment::from_upload(&upload.id));
client.emails().send(&email).await?;

// Scheduling, rescheduling and canceling.
let sent = client
    .emails()
    .send(&SendEmail::new("a@acme.com", "x@example.com", "Later").text("…").scheduled_at("2027-01-04T09:00:00+01:00"))
    .await?;
let id = sent.id.unwrap_or_default();
client.emails().update(&id, &EmailsUpdateRequest::new("2027-01-05T09:00:00+01:00")).await?; // reschedule
client.emails().cancel(&id).await?;
client.emails().cancel_scheduled(&EmailsCancelScheduledRequest::new().batch_id("…")).await?;

// Look up and list.
let email = client.emails().get(&id).await?;
let page = client.emails().list(&EmailsListParams::new().status("bounced").tag("order_id", "1042")).await?;
# let _ = (email, page);
# Ok(()) }
```

Request bodies over 4,000,000 bytes are refused before sending (`Error::RequestTooLarge`, code
`payload_too_large`): upload big files with `emails().attachments().create(..)`.

### Idempotency

Operations that take an `Idempotency-Key` (sending email and batches, events, profile upserts,
inbox sends, …) get a fresh random UUID v4 per call, reused across that call's retries, so a
retry never sends twice. To make your own retries safe across processes, pass your own key:

```rust,no_run
# use rampsend::*;
# async fn f(client: Rampsend, email: SendEmail) -> Result<(), Error> {
client
    .emails()
    .with_options(RequestOptions::new().idempotency_key("order-1042-receipt"))
    .send(&email)
    .await?;
# Ok(()) }
```

Keys are 1–255 printable ASCII characters, without leading/trailing spaces, and can't start
with `flow:`. Setting a key on an operation that doesn't take one is refused. An accessor
built with a key sends that same key on every call made through it: build one per logical call.

## Errors

Every call returns `Result<T, rampsend::Error>`. The same accessors work on every variant:

```rust,no_run
# use rampsend::*;
# async fn f(client: Rampsend, email: SendEmail) {
match client.emails().send(&email).await {
    Ok(res) => println!("sent {:?}", res.id),
    Err(Error::ConfirmationRequired(c)) => { /* a 409 conflict: see "Two-step changes" */ }
    Err(err) => {
        eprintln!(
            "status {:?} code {:?}: {} (request {:?}, retry after {:?})",
            err.status(), err.code(), err.message(), err.request_id(), err.retry_after()
        );
        for field in err.errors() {
            eprintln!("  {}: {}", field.pointer, field.detail);
        }
        if let Some(ErrorKind::RateLimit) = err.kind() { /* wait err.retry_after() */ }
    }
}
# }
```

| Variant | `code()` | When |
| --- | --- | --- |
| `Error::Api(ApiError)` | the API's code (`validation_error`, `rate_limited`, …) | an error answer; `ApiError.kind` is `Authentication` 401, `Permission` 403, `NotFound` 404, `Conflict` 409, `Validation` 400/413/415/422, `Quota` 402 and limit codes, `RateLimit` 429, `Server` 5xx, `Other` |
| `Error::ConfirmationRequired` | `confirm_required` | HTTP 409 for a connected app (OAuth): a smaller destructive call waits for a person; `kind()` is `Conflict`, `confirm_token()` reads the token |
| `Error::Connection` | `network_error` | no response |
| `Error::Timeout` | `timeout` | no response in time |
| `Error::Redirect` | `unexpected_redirect` | a 3xx: never followed and never retried |
| `Error::ResponseTooLarge`, `Decode`, `PaginationLoop`, `TooManyPages` | `invalid_response` | an answer the client won't use (`Decode` never quotes the answer) |
| `Error::RequestTooLarge` | `payload_too_large` | body over 4,000,000 bytes, not sent |
| `Error::Config`, `InvalidArgument`, `WebhookVerification` | none | refused locally |

`ApiError` also keeps `title`, `type_uri` and the parsed problem `body`; `request_id` is the
`X-Request-Id` header, else the problem `instance`.

## Retries

Up to 2 retries by default (`max_retries`, 0 turns them off, at most 5), exponential back-off
with full jitter (0.5 s base, 8 s cap), or the server's `Retry-After`:

- codes `rate_limited`, `recipient_rate_limited`, `service_unavailable` and
  `idempotency_conflict`, for any operation (a 503 without a code is reported as
  `service_unavailable` but retried only like other 5xx, below);
- `internal_error`, other 5xx, timeouts and connection errors **only** for operations that are
  safe to repeat (GET / PUT / DELETE, or calls that carry an `Idempotency-Key`);
- never when `Retry-After` asks for more than 60 seconds, or holds anything other than a
  number of seconds (e.g. a date, a negative number, garbage): the error comes back at once;
- never for a redirect (whatever its body says) or an answer over the size limit.

An `idempotency_key` on an operation that doesn't take one is refused before sending (it can
never make a call retryable).

Limits are answers, not hiccups: quota and policy codes (`daily_limit_reached`,
`plan_limit_reached`, `trial_limit_reached`, `scheduled_limit_reached`,
`agent_subscribe_limit`, `upload_limit_reached`, `fetch_limit_reached`, `allowance_exhausted`,
…) and every other 4xx are never retried, and a refused or held send is returned as it is.
Don't split, reword or reroute a refused call to get past a limit.

## Pagination

Paginated listings return a `Page<T>` (`data`, `next_cursor` or `has_more`, `has_next()`), and
have a `…_stream` twin that fetches pages as you read. Cursor listings follow `next_cursor`
until it is null; `profiles.list` counts `page` up while `has_more` is true. `Page::data` holds
the listing's items whatever the answer calls them (`forms().submissions().list` answers
`submissions`).

```rust,no_run
# use rampsend::*;
use futures_util::StreamExt;
# async fn f(client: Rampsend) -> Result<(), Error> {
let mut emails = client.emails().list_stream(&EmailsListParams::new().status("bounced").limit(100));
while let Some(email) = emails.next().await {
    let email = email?;
    println!("{} {}", email.id, email.to);
}
# Ok(()) }
```

A stream ends with `Error::PaginationLoop` if the server repeats a cursor and with
`Error::TooManyPages` after 10,000 pages.

## Webhooks

Verify every delivery before trusting it. Pass the **raw request body** exactly as received
(`&[u8]`, `&str`, `Vec<u8>`, …). A parsed JSON value doesn't compile: re-serializing changes
the bytes, so it could never verify.

```rust,no_run
fn handle(raw_body: &[u8], headers: &reqwest::header::HeaderMap) -> Result<(), rampsend::Error> {
    let secret = std::env::var("RAMPSEND_WEBHOOK_SECRET").unwrap_or_default(); // whsec_…
    let event = rampsend::webhooks::verify(raw_body, headers, &secret)?;
    // Deliveries can repeat: skip event.id values you've already processed.
    match event.event_type.as_deref() {
        Some("email.delivered") => { /* event.data */ }
        _ => {}
    }
    Ok(())
}
```

Headers can be any `WebhookHeaders` container: an `http::HeaderMap`, `HashMap`, `BTreeMap`,
or a slice / array / `Vec` of `(name, value)` pairs; lookups ignore case. `verify` checks
`webhook-id`, `webhook-timestamp` and `webhook-signature` (several `v1,…` signatures while a
secret rotates; any one matching is enough), falls back to `Rampsend-Signature: t=…,v1=…`
when `webhook-signature` is absent, compares in constant time, refuses timestamps more than 5
minutes away in either direction and bodies over 1 MB. For other limits build a verifier once:
`Webhook::new(&secret)?.tolerance(..)?.max_body_bytes(..)?` (tolerance more than 0 and at most
1 hour, body limit 1 byte to 64 MB; anything else is `InvalidOption`). At most 20 signature
entries are read from a header. Failures are a `WebhookVerificationError` with a short reason,
never the secret, the expected signature or the body.

## Two-step changes

Big actions (campaign send / cancel / reschedule / remove, profile and segment remove,
automation publish, bulk changes, sending from an inbox, …) can answer **202** with a summary
and a `confirm_token` instead of acting (whether they do depends on the caller: campaign send /
cancel / remove act at once for API keys and ask only connected apps). Their methods return `Confirmable<T>`:
`Confirmable::Pending(ConfirmationRequest)` (nothing happened yet) or `Confirmable::Done(T)`.
The SDK never repeats the call and never uses the token on its own: show the summary to a
person and, only once they agree, call the same method again with the same arguments plus
`confirm_token`.

```rust,no_run
# use rampsend::*;
# async fn f(client: Rampsend) -> Result<(), Error> {
match client.campaigns().send("cmp_123", None).await? {
    Confirmable::Pending(req) => {
        for line in &req.summary { println!("{line}"); }
        for w in &req.warnings { println!("warning: {w}"); }
        // `req.counts`, `req.expires_at`, `req.action_required`, and the whole answer in `req.body`.
        // Only after a person agreed:
        // let body = CampaignSendRequest::new().confirm_token(req.confirm_token.clone());
        // let sent = client.campaigns().send("cmp_123", Some(&body)).await?;
    }
    Confirmable::Done(sent) => println!("{} → {} people", sent.status, sent.recipients),
}
# Ok(()) }
```

A send held for a person's approval in the app (`held: true`, e.g. a campaign send waiting on an
approval) is `Pending` too, with `req.held`, `req.review_url` and `req.approval_id` and no token
(`confirm_token()` is `None`, `is_held()` is true): nothing was sent, and only the approval in the
app releases it.

`is_pending()`, `is_held()`, `confirm_token()`, `pending()`, `done()`, `into_done()` and
`into_result()` are there when a `match` is too much. Deletes take the token as a query parameter
(`SegmentsRemoveParams::new().confirm_token(..)`), the others in their body.

Which shape an operation uses comes from the API manifest (`confirm_status`): only the 202
operations return `Confirmable<T>`. The others return their plain type, and any confirmation or
held answer they get (a 409, or a 2xx carrying a `confirm_token` or `held: true`) is
`Error::ConfirmationRequired`, never a success.

Smaller destructive calls ask connected apps (OAuth) to confirm with an HTTP **409**
`confirm_required` instead: `Error::ConfirmationRequired`, a conflict (`err.kind()` is
`Some(ErrorKind::Conflict)`) with the same fields and `err.confirm_token()`:

```rust,no_run
# use rampsend::*;
# async fn f(client: Rampsend) -> Result<(), Error> {
match client.suppressions().remove("ada@example.com", &SuppressionsRemoveParams::new()).await {
    Err(err) if err.confirm_token().is_some() => {
        let c = err.confirmation().unwrap();
        for line in &c.summary { println!("{line}"); }
        // Only after a person agreed: repeat with
        // SuppressionsRemoveParams::new().confirm_token(err.confirm_token().unwrap())
    }
    other => { other?; }
}
# Ok(()) }
```

Tokens are short-lived and single-use; `Debug` output never shows them.

## Templates and campaigns

```rust,no_run
# use rampsend::*;
# async fn f(client: Rampsend) -> Result<(), Error> {
let template = client
    .templates()
    .create(&TemplatesCreateRequest::new("Welcome").subject("Welcome, {{ first_name }}").html("<p>Hi {{ first_name }}</p>"))
    .await?;
let preview = client
    .templates()
    .render(&template.id, Some(&TemplatesRenderRequest::new().email("ada@example.com")))
    .await?;
println!("{}", preview.subject);

let campaign = client
    .campaigns()
    .create(
        &CampaignCreateRequest::new("Spring sale")
            .template_id(template.id.clone())
            .audience(CampaignAudience::new().lists(vec!["list_123".to_string()])),
    )
    .await?;
// Sending is two-step: see above.
let pending = client.campaigns().send(&campaign.id, None).await?;
# let _ = pending;
# Ok(()) }
```

## Downloads and long polls

CSV downloads (`imports().get_results_csv(id)`, `migrations().get_issues_csv(id)`) send
`Accept: text/csv` and return the text as a `String`, under the same response size limit;
their errors are JSON problems like everywhere else. `inboxes().wait_for_messages(id, params)`
waits up to `params.timeout` seconds (default 25, at most 50) for new mail; each attempt gets
that wait + 15 s unless you set a per-call `timeout`.

## Every resource

Every operation is an async method on a resource accessor named after the API reference:
`emails.batch.send` is `client.emails().batch().send(..)`, `threads.notes.create` is
`client.threads().notes().create(..)`. Models keep fields this version doesn't know yet in
`extra_fields`, and enum-like fields are plain strings, so new values never break
deserialization. Each method's doc comment carries the API's own description.

<!-- BEGIN GENERATED RESOURCES (codegen/generate.py) -->
308 operations, generated from the API manifest (API version `2026-12-07`). Path values are
`&str` arguments, `body` is the typed request (`…Request`, a component model or JSON),
`params` the optional query parameters (`…Params::new()`).

| Operation | Rust | HTTP | Notes |
| --- | --- | --- | --- |
| `account.get` | `client.account().get()` | `GET /account` |  |
| `account.getCredits` | `client.account().get_credits()` | `GET /credits` |  |
| `account.getHealth` | `client.account().get_health()` | `GET /account/health` |  |
| `account.getStats` | `client.account().get_stats(params)` | `GET /stats` |  |
| `account.getUsage` | `client.account().get_usage()` | `GET /usage` |  |
| `analytics.explore` | `client.analytics().explore(body)` | `POST /analytics/explore` |  |
| `analytics.exploreByQuery` | `client.analytics().explore_by_query(params)` | `GET /analytics/explore` |  |
| `analytics.getAudience` | `client.analytics().get_audience(params)` | `GET /analytics/audience` |  |
| `analytics.getAudienceBreakdown` | `client.analytics().get_audience_breakdown(params)` | `GET /analytics/audience/breakdown` |  |
| `analytics.getCohorts` | `client.analytics().get_cohorts(params)` | `GET /analytics/cohorts` |  |
| `analytics.getOverview` | `client.analytics().get_overview(params)` | `GET /analytics/overview` |  |
| `analytics.getRevenue` | `client.analytics().get_revenue(params)` | `GET /analytics/revenue` |  |
| `analytics.getRevenueBreakdown` | `client.analytics().get_revenue_breakdown(params)` | `GET /analytics/revenue/breakdown` |  |
| `analytics.reportSchedule.get` | `client.analytics().report_schedule().get()` | `GET /analytics/report-schedule` |  |
| `analytics.reportSchedule.set` | `client.analytics().report_schedule().set(body)` | `PUT /analytics/report-schedule` |  |
| `analytics.views.create` | `client.analytics().views().create(body)` | `POST /analytics/views` |  |
| `analytics.views.get` | `client.analytics().views().get(id)` | `GET /analytics/views/{id}` |  |
| `analytics.views.list` | `client.analytics().views().list()` | `GET /analytics/views` |  |
| `analytics.views.remove` | `client.analytics().views().remove(id)` | `DELETE /analytics/views/{id}` |  |
| `analytics.views.run` | `client.analytics().views().run(id, params)` | `GET /analytics/views/{id}/run` |  |
| `analytics.views.update` | `client.analytics().views().update(id, body)` | `PATCH /analytics/views/{id}` |  |
| `automations.audit` | `client.automations().audit(id, params)` | `GET /flows/{id}/audit` |  |
| `automations.backfill` | `client.automations().backfill(id, body)` | `POST /flows/{id}/backfill` | two-step (`Confirmable`) |
| `automations.create` | `client.automations().create(body)` | `POST /flows` | idempotency key |
| `automations.emails.get` | `client.automations().emails().get(id, node_id)` | `GET /flows/{id}/messages/{nodeId}` |  |
| `automations.emails.getVariant` | `client.automations().emails().get_variant(id, node_id, key)` | `GET /flows/{id}/messages/{nodeId}/variants/{key}` |  |
| `automations.emails.update` | `client.automations().emails().update(id, node_id, body)` | `PUT /flows/{id}/messages/{nodeId}` |  |
| `automations.emails.updateVariant` | `client.automations().emails().update_variant(id, node_id, key, body)` | `PUT /flows/{id}/messages/{nodeId}/variants/{key}` |  |
| `automations.experiments.get` | `client.automations().experiments().get(id, node_id)` | `GET /flows/{id}/experiments/{nodeId}` |  |
| `automations.experiments.pickWinner` | `client.automations().experiments().pick_winner(id, node_id, body)` | `POST /flows/{id}/experiments/{nodeId}/winner` | two-step (`Confirmable`) |
| `automations.get` | `client.automations().get(id)` | `GET /flows/{id}` |  |
| `automations.getReport` | `client.automations().get_report(id, params)` | `GET /flows/{id}/report` |  |
| `automations.getSchema` | `client.automations().get_schema(params)` | `GET /flows/schema` |  |
| `automations.list` | `client.automations().list(params)` | `GET /flows` |  |
| `automations.listTemplates` | `client.automations().list_templates()` | `GET /flow-templates` |  |
| `automations.previewBackfill` | `client.automations().preview_backfill(id, params)` | `GET /flows/{id}/backfill` |  |
| `automations.publish` | `client.automations().publish(id, body)` | `POST /flows/{id}/publish` | two-step (`Confirmable`) |
| `automations.remove` | `client.automations().remove(id)` | `DELETE /flows/{id}` |  |
| `automations.runs.create` | `client.automations().runs().create(id, body)` | `POST /flows/{id}/runs` | idempotency key |
| `automations.runs.exit` | `client.automations().runs().exit(run_id, params)` | `DELETE /flow-runs/{runId}` | may need confirmation (409 error) |
| `automations.runs.get` | `client.automations().runs().get(run_id)` | `GET /flow-runs/{runId}` |  |
| `automations.runs.list` | `client.automations().runs().list(id, params)` | `GET /flows/{id}/runs` | paginated (cursor): `list_stream` |
| `automations.runs.retry` | `client.automations().runs().retry(run_id)` | `POST /flow-runs/{runId}/retry` |  |
| `automations.saveDraft` | `client.automations().save_draft(id, body)` | `PUT /flows/{id}/draft` | `if_match` option |
| `automations.setStatus` | `client.automations().set_status(id, body)` | `POST /flows/{id}/status` |  |
| `automations.simulate` | `client.automations().simulate(id, body)` | `POST /flows/{id}/simulate` |  |
| `automations.update` | `client.automations().update(id, body)` | `PATCH /flows/{id}` |  |
| `automations.validate` | `client.automations().validate(body)` | `POST /flows/validate` |  |
| `campaigns.cancel` | `client.campaigns().cancel(id, body)` | `POST /campaigns/{id}/cancel` | two-step (`Confirmable`) |
| `campaigns.create` | `client.campaigns().create(body)` | `POST /campaigns` |  |
| `campaigns.duplicate` | `client.campaigns().duplicate(id)` | `POST /campaigns/{id}/duplicate` |  |
| `campaigns.get` | `client.campaigns().get(id, params)` | `GET /campaigns/{id}` |  |
| `campaigns.getCalendar` | `client.campaigns().get_calendar(from, to, params)` | `GET /campaigns/calendar` |  |
| `campaigns.getReport` | `client.campaigns().get_report(id)` | `GET /campaigns/{id}/report` |  |
| `campaigns.list` | `client.campaigns().list(params)` | `GET /campaigns` | paginated (cursor): `list_stream` |
| `campaigns.remove` | `client.campaigns().remove(id, params)` | `DELETE /campaigns/{id}` | two-step (`Confirmable`) |
| `campaigns.reschedule` | `client.campaigns().reschedule(id, body)` | `POST /campaigns/{id}/reschedule` | may need confirmation (409 error) |
| `campaigns.send` | `client.campaigns().send(id, body)` | `POST /campaigns/{id}/send` | two-step (`Confirmable`) |
| `campaigns.update` | `client.campaigns().update(id, body)` | `PATCH /campaigns/{id}` | may need confirmation (409 error) |
| `csat.getReport` | `client.csat().get_report(params)` | `GET /csat-report` |  |
| `domains.check` | `client.domains().check(id)` | `POST /domains/{id}/check` |  |
| `domains.checkPrefix` | `client.domains().check_prefix(root, params)` | `GET /domains/prefix-check` |  |
| `domains.create` | `client.domains().create(body)` | `POST /domains` |  |
| `domains.get` | `client.domains().get(id)` | `GET /domains/{id}` |  |
| `domains.getSetupInstructions` | `client.domains().get_setup_instructions(id, params)` | `GET /domains/{id}/setup-instructions` |  |
| `domains.list` | `client.domains().list()` | `GET /domains` |  |
| `domains.remove` | `client.domains().remove(id)` | `DELETE /domains/{id}` |  |
| `domains.resume` | `client.domains().resume(id, body)` | `POST /domains/{id}/resume` |  |
| `domains.update` | `client.domains().update(id, body)` | `PATCH /domains/{id}` |  |
| `draftFeedback.get` | `client.draft_feedback().get(id)` | `GET /draft-feedback/{id}` |  |
| `draftFeedback.list` | `client.draft_feedback().list(params)` | `GET /draft-feedback` | paginated (cursor): `list_stream` |
| `draftRequests.cancel` | `client.draft_requests().cancel(id)` | `DELETE /draft-requests/{id}` |  |
| `draftRequests.claim` | `client.draft_requests().claim(id)` | `POST /draft-requests/{id}/claim` |  |
| `draftRequests.complete` | `client.draft_requests().complete(id, body)` | `POST /draft-requests/{id}/complete` |  |
| `draftRequests.create` | `client.draft_requests().create(body)` | `POST /draft-requests` |  |
| `draftRequests.get` | `client.draft_requests().get(id)` | `GET /draft-requests/{id}` |  |
| `draftRequests.list` | `client.draft_requests().list(params)` | `GET /draft-requests` | paginated (cursor): `list_stream` |
| `drafts.comments.create` | `client.drafts().comments().create(id, body)` | `POST /drafts/{id}/comments` |  |
| `drafts.comments.list` | `client.drafts().comments().list(id)` | `GET /drafts/{id}/comments` |  |
| `drafts.list` | `client.drafts().list(params)` | `GET /drafts` | paginated (cursor): `list_stream` |
| `emails.attachments.create` | `client.emails().attachments().create(body)` | `POST /emails/attachments` | idempotency key |
| `emails.batch.send` | `client.emails().batch().send(body)` | `POST /emails/batch` | idempotency key; `batch_validation` option |
| `emails.cancel` | `client.emails().cancel(id)` | `POST /emails/{id}/cancel` | idempotency key |
| `emails.cancelScheduled` | `client.emails().cancel_scheduled(body)` | `POST /emails/scheduled/cancel` | idempotency key |
| `emails.get` | `client.emails().get(id)` | `GET /emails/{id}` |  |
| `emails.list` | `client.emails().list(params)` | `GET /emails` | paginated (cursor): `list_stream` |
| `emails.send` | `client.emails().send(body)` | `POST /emails` | idempotency key |
| `emails.update` | `client.emails().update(id, body)` | `PATCH /emails/{id}` |  |
| `events.track` | `client.events().track(body)` | `POST /events` | idempotency key |
| `events.trackBulk` | `client.events().track_bulk(body)` | `POST /events/bulk` | idempotency key |
| `folders.create` | `client.folders().create(body)` | `POST /folders` |  |
| `folders.list` | `client.folders().list(kind)` | `GET /folders` |  |
| `folders.move` | `client.folders().r#move(body)` | `POST /folders/move` |  |
| `folders.remove` | `client.folders().remove(id, params)` | `DELETE /folders/{id}` | may need confirmation (409 error) |
| `folders.rename` | `client.folders().rename(id, body)` | `PATCH /folders/{id}` |  |
| `forms.compare` | `client.forms().compare(params)` | `GET /forms/compare` |  |
| `forms.create` | `client.forms().create(body)` | `POST /forms` |  |
| `forms.duplicate` | `client.forms().duplicate(id)` | `POST /forms/{id}/duplicate` |  |
| `forms.experiment.get` | `client.forms().experiment().get(id, params)` | `GET /forms/{id}/experiment` |  |
| `forms.experiment.pickWinner` | `client.forms().experiment().pick_winner(id, body)` | `POST /forms/{id}/experiment/winner` | two-step (`Confirmable`) |
| `forms.experiment.set` | `client.forms().experiment().set(id, body)` | `PUT /forms/{id}/experiment` |  |
| `forms.experiment.setAutoSwitch` | `client.forms().experiment().set_auto_switch(id, body)` | `POST /forms/{id}/experiment/auto-switch` | two-step (`Confirmable`) |
| `forms.experiment.stop` | `client.forms().experiment().stop(id, body)` | `POST /forms/{id}/experiment/stop` | two-step (`Confirmable`) |
| `forms.get` | `client.forms().get(id, params)` | `GET /forms/{id}` |  |
| `forms.getBreakdown` | `client.forms().get_breakdown(id, params)` | `GET /forms/{id}/breakdown` |  |
| `forms.getStats` | `client.forms().get_stats(id, params)` | `GET /forms/{id}/stats` |  |
| `forms.getValue` | `client.forms().get_value(id, params)` | `GET /forms/{id}/value` |  |
| `forms.install.check` | `client.forms().install().check(body)` | `POST /forms/install/check` |  |
| `forms.install.get` | `client.forms().install().get(params)` | `GET /forms/install` |  |
| `forms.list` | `client.forms().list(params)` | `GET /forms` |  |
| `forms.previewPublish` | `client.forms().preview_publish(id)` | `GET /forms/{id}/publish` |  |
| `forms.publish` | `client.forms().publish(id, body)` | `POST /forms/{id}/publish` | may need confirmation (409 error) |
| `forms.remove` | `client.forms().remove(id, params)` | `DELETE /forms/{id}` | may need confirmation (409 error) |
| `forms.setStatus` | `client.forms().set_status(id, body)` | `POST /forms/{id}/status` | may need confirmation (409 error) |
| `forms.site.get` | `client.forms().site().get()` | `GET /forms/site` |  |
| `forms.site.set` | `client.forms().site().set(body)` | `PUT /forms/site` |  |
| `forms.submissions.list` | `client.forms().submissions().list(id, params)` | `GET /forms/{id}/submissions` | paginated (cursor): `list_stream` |
| `forms.update` | `client.forms().update(id, body)` | `PATCH /forms/{id}` |  |
| `forms.variants.update` | `client.forms().variants().update(id, key, body)` | `PUT /forms/{id}/variants/{key}` |  |
| `forms.versions.list` | `client.forms().versions().list(id)` | `GET /forms/{id}/versions` |  |
| `goodwillCoupons.get` | `client.goodwill_coupons().get()` | `GET /goodwill-coupons` |  |
| `goodwillCoupons.issueCode` | `client.goodwill_coupons().issue_code(id, body)` | `POST /stores/coupon-templates/{id}/codes` |  |
| `goodwillCoupons.set` | `client.goodwill_coupons().set(body)` | `PUT /goodwill-coupons` |  |
| `imports.create` | `client.imports().create(body)` | `POST /imports` | may need confirmation (409 error) |
| `imports.get` | `client.imports().get(id)` | `GET /imports/{id}` |  |
| `imports.getResultsCsv` | `client.imports().get_results_csv(id)` | `GET /imports/{id}/results.csv` | CSV text (`String`) |
| `imports.list` | `client.imports().list(params)` | `GET /imports` |  |
| `inboxDomains.check` | `client.inbox_domains().check(id)` | `POST /inbox-domains/{id}/check` |  |
| `inboxDomains.create` | `client.inbox_domains().create(body)` | `POST /inbox-domains` |  |
| `inboxDomains.list` | `client.inbox_domains().list()` | `GET /inbox-domains` |  |
| `inboxDomains.remove` | `client.inbox_domains().remove(id, params)` | `DELETE /inbox-domains/{id}` | may need confirmation (409 error) |
| `inboxes.aliases.create` | `client.inboxes().aliases().create(id, body)` | `POST /inboxes/{id}/aliases` |  |
| `inboxes.aliases.remove` | `client.inboxes().aliases().remove(id, aid)` | `DELETE /inboxes/{id}/aliases/{aid}` |  |
| `inboxes.attachmentPolicy.get` | `client.inboxes().attachment_policy().get(id)` | `GET /inboxes/{id}/attachment-policy` |  |
| `inboxes.attachmentPolicy.set` | `client.inboxes().attachment_policy().set(id, body)` | `PUT /inboxes/{id}/attachment-policy` |  |
| `inboxes.create` | `client.inboxes().create(body)` | `POST /inboxes` |  |
| `inboxes.get` | `client.inboxes().get(id)` | `GET /inboxes/{id}` |  |
| `inboxes.getCombinedReport` | `client.inboxes().get_combined_report(params)` | `GET /inbox-report` |  |
| `inboxes.getReport` | `client.inboxes().get_report(id, params)` | `GET /inboxes/{id}/report` |  |
| `inboxes.guidance.get` | `client.inboxes().guidance().get(id)` | `GET /inboxes/{id}/guidance` |  |
| `inboxes.guidance.set` | `client.inboxes().guidance().set(id, body)` | `PUT /inboxes/{id}/guidance` |  |
| `inboxes.hours.get` | `client.inboxes().hours().get(id)` | `GET /inboxes/{id}/hours` |  |
| `inboxes.hours.set` | `client.inboxes().hours().set(id, body)` | `PUT /inboxes/{id}/hours` |  |
| `inboxes.list` | `client.inboxes().list()` | `GET /inboxes` |  |
| `inboxes.remove` | `client.inboxes().remove(id, params)` | `DELETE /inboxes/{id}` | may need confirmation (409 error) |
| `inboxes.restore` | `client.inboxes().restore(id, body)` | `POST /inboxes/{id}/restore` |  |
| `inboxes.rules.list` | `client.inboxes().rules().list(id)` | `GET /inboxes/{id}/rules` |  |
| `inboxes.rules.set` | `client.inboxes().rules().set(id, body)` | `PUT /inboxes/{id}/rules` | may need confirmation (409 error) |
| `inboxes.rules.test` | `client.inboxes().rules().test(id, body)` | `POST /inboxes/{id}/rules/test` |  |
| `inboxes.send` | `client.inboxes().send(id, body)` | `POST /inboxes/{id}/messages` | may need confirmation (409 error); idempotency key |
| `inboxes.senderLists.get` | `client.inboxes().sender_lists().get(id)` | `GET /inboxes/{id}/lists` |  |
| `inboxes.senderLists.set` | `client.inboxes().sender_lists().set(id, body)` | `PUT /inboxes/{id}/lists` | may need confirmation (409 error) |
| `inboxes.threads.list` | `client.inboxes().threads().list(id, params)` | `GET /inboxes/{id}/threads` | paginated (cursor): `list_stream` |
| `inboxes.update` | `client.inboxes().update(id, body)` | `PATCH /inboxes/{id}` |  |
| `inboxes.uploads.create` | `client.inboxes().uploads().create(id, body)` | `POST /inboxes/{id}/uploads` |  |
| `inboxes.waitForMessages` | `client.inboxes().wait_for_messages(id, params)` | `GET /inboxes/{id}/wait` | long poll |
| `inboxLabels.create` | `client.inbox_labels().create(body)` | `POST /inbox-labels` |  |
| `inboxLabels.get` | `client.inbox_labels().get(id)` | `GET /inbox-labels/{id}` |  |
| `inboxLabels.list` | `client.inbox_labels().list()` | `GET /inbox-labels` |  |
| `inboxLabels.remove` | `client.inbox_labels().remove(id, params)` | `DELETE /inbox-labels/{id}` | may need confirmation (409 error) |
| `inboxLabels.update` | `client.inbox_labels().update(id, body)` | `PATCH /inbox-labels/{id}` |  |
| `inboxMessages.attachments.get` | `client.inbox_messages().attachments().get(id, aid)` | `GET /messages/{id}/attachments/{aid}` |  |
| `inboxMessages.attachments.list` | `client.inbox_messages().attachments().list(id)` | `GET /messages/{id}/attachments` |  |
| `inboxMessages.forward` | `client.inbox_messages().forward(id, body)` | `POST /messages/{id}/forward` | may need confirmation (409 error); idempotency key |
| `inboxMessages.get` | `client.inbox_messages().get(id, params)` | `GET /messages/{id}` |  |
| `inboxMessages.getRaw` | `client.inbox_messages().get_raw(id)` | `GET /messages/{id}/raw` |  |
| `inboxMessages.release` | `client.inbox_messages().release(id)` | `POST /messages/{id}/release` |  |
| `inboxSenders.create` | `client.inbox_senders().create(body)` | `POST /inbox-senders` | may need confirmation (409 error) |
| `inboxSenders.list` | `client.inbox_senders().list(params)` | `GET /inbox-senders` |  |
| `inboxSenders.remove` | `client.inbox_senders().remove(id)` | `DELETE /inbox-senders/{id}` |  |
| `lists.copyFrom` | `client.lists().copy_from(id, body)` | `POST /lists/{id}/copy-from` |  |
| `lists.create` | `client.lists().create(body)` | `POST /lists` |  |
| `lists.get` | `client.lists().get(id)` | `GET /lists/{id}` |  |
| `lists.getEngagement` | `client.lists().get_engagement(id, params)` | `GET /lists/{id}/engagement` |  |
| `lists.getGrowth` | `client.lists().get_growth(id, params)` | `GET /lists/{id}/growth` |  |
| `lists.list` | `client.lists().list()` | `GET /lists` |  |
| `lists.profiles.add` | `client.lists().profiles().add(id, body)` | `POST /lists/{id}/profiles` |  |
| `lists.profiles.remove` | `client.lists().profiles().remove(id, body)` | `DELETE /lists/{id}/profiles` |  |
| `lists.remove` | `client.lists().remove(id)` | `DELETE /lists/{id}` |  |
| `lists.update` | `client.lists().update(id, body)` | `PATCH /lists/{id}` |  |
| `metrics.getProperties` | `client.metrics().get_properties(id, params)` | `GET /metrics/{id}/properties` |  |
| `metrics.list` | `client.metrics().list(params)` | `GET /metrics` |  |
| `migrations.cancel` | `client.migrations().cancel(id, params)` | `POST /migrations/{id}/cancel` | may need confirmation (409 error) |
| `migrations.create` | `client.migrations().create(body)` | `POST /migrations` |  |
| `migrations.get` | `client.migrations().get(id)` | `GET /migrations/{id}` |  |
| `migrations.getIssuesCsv` | `client.migrations().get_issues_csv(id)` | `GET /migrations/{id}/issues.csv` | CSV text (`String`) |
| `migrations.getSummaries` | `client.migrations().get_summaries(id, params)` | `GET /migrations/{id}/summaries` |  |
| `migrations.list` | `client.migrations().list(params)` | `GET /migrations` |  |
| `migrations.pause` | `client.migrations().pause(id)` | `POST /migrations/{id}/pause` |  |
| `migrations.rescan` | `client.migrations().rescan(id)` | `POST /migrations/{id}/scan` |  |
| `migrations.resume` | `client.migrations().resume(id)` | `POST /migrations/{id}/resume` |  |
| `migrations.source.connect` | `client.migrations().source().connect(id, body)` | `POST /migrations/{id}/source` |  |
| `migrations.source.disconnect` | `client.migrations().source().disconnect(id)` | `DELETE /migrations/{id}/source` |  |
| `migrations.sources.list` | `client.migrations().sources().list()` | `GET /migrations/sources` |  |
| `migrations.start` | `client.migrations().start(id, body)` | `POST /migrations/{id}/start` | two-step (`Confirmable`) |
| `migrations.sync` | `client.migrations().sync(id)` | `POST /migrations/{id}/sync` |  |
| `migrations.update` | `client.migrations().update(id, body)` | `PATCH /migrations/{id}` |  |
| `privacy.erase` | `client.privacy().erase(body)` | `POST /privacy/erase` | may need confirmation (409 error) |
| `privacy.export` | `client.privacy().export(body)` | `POST /privacy/export` | may need confirmation (409 error) |
| `privacy.listRequests` | `client.privacy().list_requests(params)` | `GET /privacy/requests` |  |
| `profiles.bulk.get` | `client.profiles().bulk().get(job_id)` | `GET /profiles/bulk` |  |
| `profiles.bulk.update` | `client.profiles().bulk().update(body)` | `POST /profiles/bulk` | two-step (`Confirmable`) |
| `profiles.get` | `client.profiles().get(id)` | `GET /profiles/{id}` |  |
| `profiles.list` | `client.profiles().list(params)` | `GET /profiles` | paginated (page): `list_stream` |
| `profiles.lists.list` | `client.profiles().lists().list(id, params)` | `GET /profiles/{id}/lists` | paginated (cursor): `list_stream` |
| `profiles.remove` | `client.profiles().remove(id, params)` | `DELETE /profiles/{id}` | two-step (`Confirmable`) |
| `profiles.segments.list` | `client.profiles().segments().list(id, params)` | `GET /profiles/{id}/segments` | paginated (cursor): `list_stream` |
| `profiles.update` | `client.profiles().update(id, body)` | `PATCH /profiles/{id}` |  |
| `profiles.upsert` | `client.profiles().upsert(body)` | `POST /profiles` | idempotency key |
| `savedReplies.create` | `client.saved_replies().create(body)` | `POST /saved-replies` |  |
| `savedReplies.get` | `client.saved_replies().get(id)` | `GET /saved-replies/{id}` |  |
| `savedReplies.list` | `client.saved_replies().list(params)` | `GET /saved-replies` |  |
| `savedReplies.remove` | `client.saved_replies().remove(id, params)` | `DELETE /saved-replies/{id}` | may need confirmation (409 error) |
| `savedReplies.render` | `client.saved_replies().render(id, body)` | `POST /saved-replies/{id}/render` |  |
| `savedReplies.update` | `client.saved_replies().update(id, body)` | `PATCH /saved-replies/{id}` |  |
| `scheduledReplies.cancel` | `client.scheduled_replies().cancel(id)` | `DELETE /scheduled-replies/{id}` |  |
| `segments.count` | `client.segments().count(body)` | `POST /segments/count` |  |
| `segments.create` | `client.segments().create(body)` | `POST /segments` |  |
| `segments.get` | `client.segments().get(id)` | `GET /segments/{id}` |  |
| `segments.getEngagement` | `client.segments().get_engagement(id, params)` | `GET /segments/{id}/engagement` |  |
| `segments.getGrowth` | `client.segments().get_growth(id, params)` | `GET /segments/{id}/growth` |  |
| `segments.list` | `client.segments().list()` | `GET /segments` |  |
| `segments.profiles.list` | `client.segments().profiles().list(id, params)` | `GET /segments/{id}/profiles` | paginated (cursor): `list_stream` |
| `segments.remove` | `client.segments().remove(id, params)` | `DELETE /segments/{id}` | two-step (`Confirmable`) |
| `segments.update` | `client.segments().update(id, body)` | `PATCH /segments/{id}` |  |
| `settings.attribution.get` | `client.settings().attribution().get()` | `GET /attribution-settings` |  |
| `settings.attribution.update` | `client.settings().attribution().update(body)` | `PATCH /attribution-settings` | two-step (`Confirmable`) |
| `settings.automations.get` | `client.settings().automations().get()` | `GET /automation-settings` |  |
| `settings.automations.set` | `client.settings().automations().set(body)` | `PUT /automation-settings` | two-step (`Confirmable`) |
| `settings.conversion.get` | `client.settings().conversion().get()` | `GET /conversion-setting` |  |
| `settings.conversion.update` | `client.settings().conversion().update(body)` | `PATCH /conversion-setting` |  |
| `settings.utm.get` | `client.settings().utm().get()` | `GET /utm-settings` |  |
| `settings.utm.set` | `client.settings().utm().set(body)` | `PUT /utm-settings` | two-step (`Confirmable`) |
| `slack.channels.list` | `client.slack().channels().list()` | `GET /slack-channels` |  |
| `slack.channels.remove` | `client.slack().channels().remove(id)` | `DELETE /slack-channels/{id}` |  |
| `slack.channels.set` | `client.slack().channels().set(body)` | `PUT /slack-channels` |  |
| `slack.channels.update` | `client.slack().channels().update(id, body)` | `PATCH /slack-channels/{id}` |  |
| `slack.post` | `client.slack().post(body)` | `POST /slack-posts` |  |
| `storeActions.get` | `client.store_actions().get(id)` | `GET /store-actions/{id}` |  |
| `storeActions.list` | `client.store_actions().list(params)` | `GET /store-actions` | paginated (cursor): `list_stream` |
| `stores.couponTemplates.archive` | `client.stores().coupon_templates().archive(id)` | `DELETE /stores/coupon-templates/{id}` |  |
| `stores.couponTemplates.create` | `client.stores().coupon_templates().create(body)` | `POST /stores/coupon-templates` |  |
| `stores.couponTemplates.list` | `client.stores().coupon_templates().list(params)` | `GET /stores/coupon-templates` |  |
| `stores.couponTemplates.setDefault` | `client.stores().coupon_templates().set_default(id)` | `POST /stores/coupon-templates/{id}/default` |  |
| `stores.get` | `client.stores().get(id)` | `GET /stores/{id}` |  |
| `stores.list` | `client.stores().list()` | `GET /stores` |  |
| `stores.orders.list` | `client.stores().orders().list(id, params)` | `GET /stores/{id}/orders` |  |
| `stores.previewCatalog` | `client.stores().preview_catalog(params)` | `GET /stores/catalog/preview` |  |
| `stores.products.list` | `client.stores().products().list(id, params)` | `GET /stores/{id}/products` |  |
| `stores.stockRequests.cancel` | `client.stores().stock_requests().cancel(id)` | `DELETE /stores/stock-requests/{id}` |  |
| `stores.stockRequests.create` | `client.stores().stock_requests().create(body)` | `POST /stores/stock-requests` |  |
| `stores.stockRequests.list` | `client.stores().stock_requests().list(params)` | `GET /stores/stock-requests` |  |
| `suppressions.add` | `client.suppressions().add(body)` | `POST /suppressions` | may need confirmation (409 error) |
| `suppressions.batch.add` | `client.suppressions().batch().add(body)` | `POST /suppressions/batch` | may need confirmation (409 error) |
| `suppressions.get` | `client.suppressions().get(email)` | `GET /suppressions/{email}` |  |
| `suppressions.list` | `client.suppressions().list(params)` | `GET /suppressions` | paginated (cursor): `list_stream` |
| `suppressions.remove` | `client.suppressions().remove(email, params)` | `DELETE /suppressions/{email}` | two-step (`Confirmable`) |
| `templates.create` | `client.templates().create(body)` | `POST /templates` |  |
| `templates.duplicate` | `client.templates().duplicate(id)` | `POST /templates/{id}/duplicate` |  |
| `templates.get` | `client.templates().get(id, params)` | `GET /templates/{id}` |  |
| `templates.list` | `client.templates().list(params)` | `GET /templates` | paginated (cursor): `list_stream` |
| `templates.remove` | `client.templates().remove(id, params)` | `DELETE /templates/{id}` | may need confirmation (409 error) |
| `templates.render` | `client.templates().render(id, body)` | `POST /templates/{id}/render` |  |
| `templates.starters.list` | `client.templates().starters().list()` | `GET /templates/starters` |  |
| `templates.update` | `client.templates().update(id, body)` | `PATCH /templates/{id}` |  |
| `threads.activity.list` | `client.threads().activity().list(id, params)` | `GET /threads/{id}/activity` |  |
| `threads.blockSender` | `client.threads().block_sender(id, body)` | `POST /threads/{id}/block-sender` |  |
| `threads.bulkUpdate` | `client.threads().bulk_update(body)` | `POST /threads/bulk` | may need confirmation (409 error) |
| `threads.claim.create` | `client.threads().claim().create(id, body)` | `POST /threads/{id}/claim` |  |
| `threads.claim.get` | `client.threads().claim().get(id)` | `GET /threads/{id}/claim` |  |
| `threads.claim.release` | `client.threads().claim().release(id, params)` | `DELETE /threads/{id}/claim` |  |
| `threads.csat.get` | `client.threads().csat().get(id)` | `GET /threads/{id}/csat` |  |
| `threads.csat.send` | `client.threads().csat().send(id)` | `POST /threads/{id}/csat` |  |
| `threads.draft.discard` | `client.threads().draft().discard(id, params)` | `DELETE /threads/{id}/draft` |  |
| `threads.draft.get` | `client.threads().draft().get(id)` | `GET /threads/{id}/draft` |  |
| `threads.draft.save` | `client.threads().draft().save(id, body)` | `POST /threads/{id}/draft` |  |
| `threads.export` | `client.threads().export(id, params)` | `GET /threads/{id}/export` | may need confirmation (409 error) |
| `threads.fields.get` | `client.threads().fields().get(id)` | `GET /threads/{id}/fields` |  |
| `threads.fields.set` | `client.threads().fields().set(id, body)` | `PUT /threads/{id}/fields` |  |
| `threads.fields.update` | `client.threads().fields().update(id, body)` | `PATCH /threads/{id}/fields` |  |
| `threads.get` | `client.threads().get(id)` | `GET /threads/{id}` |  |
| `threads.getContext` | `client.threads().get_context(id)` | `GET /threads/{id}/context` |  |
| `threads.handoff.create` | `client.threads().handoff().create(id, body)` | `POST /threads/{id}/handoff` |  |
| `threads.handoff.release` | `client.threads().handoff().release(id)` | `DELETE /threads/{id}/handoff` |  |
| `threads.list` | `client.threads().list(params)` | `GET /threads` | paginated (cursor): `list_stream` |
| `threads.notes.create` | `client.threads().notes().create(id, body)` | `POST /threads/{id}/notes` |  |
| `threads.notes.list` | `client.threads().notes().list(id)` | `GET /threads/{id}/notes` |  |
| `threads.relinkProfile` | `client.threads().relink_profile(id, body)` | `PUT /threads/{id}/profile` | may need confirmation (409 error) |
| `threads.reply` | `client.threads().reply(id, body)` | `POST /threads/{id}/reply` | may need confirmation (409 error); idempotency key |
| `threads.scheduledReplies.list` | `client.threads().scheduled_replies().list(id, params)` | `GET /threads/{id}/scheduled-replies` |  |
| `threads.setReturnDate` | `client.threads().set_return_date(id, body)` | `PUT /threads/{id}/return-date` |  |
| `threads.storeActions.create` | `client.threads().store_actions().create(id, body)` | `POST /threads/{id}/store-actions` | may need confirmation (409 error) |
| `threads.storeActions.list` | `client.threads().store_actions().list(id)` | `GET /threads/{id}/store-actions` |  |
| `threads.update` | `client.threads().update(id, body)` | `PATCH /threads/{id}` | may need confirmation (409 error) |
| `verifications.create` | `client.verifications().create(body)` | `POST /contacts/verify` | may need confirmation (409 error) |
| `verifications.get` | `client.verifications().get(job_id)` | `GET /contacts/verify/{jobId}` |  |
| `webhooks.create` | `client.webhooks().create(body)` | `POST /webhooks` |  |
| `webhooks.deliveries.get` | `client.webhooks().deliveries().get(id, delivery_id)` | `GET /webhooks/{id}/deliveries/{deliveryId}` |  |
| `webhooks.deliveries.list` | `client.webhooks().deliveries().list(id, params)` | `GET /webhooks/{id}/deliveries` | paginated (cursor): `list_stream` |
| `webhooks.deliveries.replay` | `client.webhooks().deliveries().replay(id, delivery_id)` | `POST /webhooks/{id}/deliveries/{deliveryId}/replay` |  |
| `webhooks.get` | `client.webhooks().get(id)` | `GET /webhooks/{id}` |  |
| `webhooks.list` | `client.webhooks().list()` | `GET /webhooks` |  |
| `webhooks.listEventTypes` | `client.webhooks().list_event_types(params)` | `GET /webhook-event-types` |  |
| `webhooks.recover` | `client.webhooks().recover(id, body)` | `POST /webhooks/{id}/recover` |  |
| `webhooks.remove` | `client.webhooks().remove(id)` | `DELETE /webhooks/{id}` |  |
| `webhooks.rotateSecret` | `client.webhooks().rotate_secret(id, body)` | `POST /webhooks/{id}/rotate-secret` |  |
| `webhooks.test` | `client.webhooks().test(id, body)` | `POST /webhooks/{id}/test` |  |
| `webhooks.update` | `client.webhooks().update(id, body)` | `PATCH /webhooks/{id}` |  |
<!-- END GENERATED RESOURCES -->

Regenerate after the API changes (Python 3, standard library only):

```sh
python3 codegen/generate.py          # main repository only: reads sdks/spec/manifest.json
cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check
```

`src/generated/`, `tests/generated_surface.rs` and the table above are generated; never edit
them by hand. The hand-written core is `src/client.rs`, `src/transport.rs`, `src/error.rs`,
`src/pagination.rs`, `src/query.rs`, `src/path.rs`, `src/emails.rs` and `src/webhooks.rs`.

## Security

- **HTTPS only.** The base URL must be `https://`; plain `http://` is accepted only for exactly
  `localhost`, `127.0.0.1` and `[::1]` (local testing). It must be printable ASCII without
  spaces or backslashes, with a DNS name or IP address as host and a port of 1–65535; URLs with
  credentials, a query, a fragment or `.` / `..` segments are refused. Scheme and host are
  lowercased. Every request URL is checked to be exactly the base path + the encoded path on
  the base origin.
- **Redirects are never followed or retried** (a 3xx is `Error::Redirect`, code
  `unexpected_redirect`), so the key only ever goes to the configured host.
- **TLS verification can't be turned off.** rustls, trusting the operating system's root
  certificates; no option disables certificate checks. Minimal containers need their CA
  bundle installed (e.g. the `ca-certificates` package).
- **The API key stays secret.** Keys with whitespace or line breaks are refused; the
  `Authorization` header is marked sensitive; `Debug` shows only a known prefix (`rs_live_`,
  `rs_test_`, else `rs_`) and the last four characters; error messages never include the key,
  and connection errors drop the request URL. Confirm tokens never appear in `Debug` or error
  messages.
- **Header injection is refused.** Extra header values, `if_match` and idempotency keys must be
  printable ASCII (spaces and tabs allowed) and at most 8 KB; managed headers can't be
  overridden, in any letter case.
- **Query keys can't smuggle parameters.** `deepObject` keys (e.g. `tag`) must be non-empty and
  free of `[` / `]`.
- **Path values can't change the path.** Each value is percent-encoded as one segment (`a/b` →
  `a%2Fb`); empty values and `.` / `..` are refused.
- **Narrow retries** (see Retries): limits are never retried, `max_retries` is capped at 5.
- **Bounded requests and responses.** Bodies over 4,000,000 bytes aren't sent; answers over
  32 MB are refused (JSON, CSV and error answers alike), stopping the transfer as soon as the
  limit is passed; the timeout covers the whole attempt, reading the body included; responses aren't decompressed; JSON goes into plain
  data types only. Decode errors give a position, never a quote from the answer, and CSV
  text never appears in errors.
- **Two-step actions are never confirmed by the SDK**: a 202 is `Confirmable::Pending` and a
  409 `confirm_required` an error; only your second call with `confirm_token` applies them. A
  held answer (`held: true`) is never reported as done, and a confirmation or held answer from
  any other operation is an error, never a success.
- **Generated code is built only from checked manifest values.** Names, paths, parameters,
  header options (never a reserved header), property names, pagination fields, `confirm_status`
  and the API version must match strict patterns before they reach Rust source; string literals
  escape every control and line-break character; descriptions become inert doc text
  (no code blocks, which `cargo test` would run, and no raw HTML).
- **No telemetry.** The only identifying header is `User-Agent: rampsend-rust/<version>`; no
  logging, no background tasks beyond the HTTP connection pool.

### Dependencies

| Crate | Why |
| --- | --- |
| `reqwest` (`json`, `rustls-tls-native-roots`, no default features) | HTTP/1.1 + TLS client with the OS root store |
| `tokio` (`time` only; already required by reqwest) | back-off sleep between retries |
| `serde`, `serde_json` | JSON models |
| `thiserror` | error types |
| `hmac`, `sha2`, `base64`, `subtle` | webhook signatures (HMAC-SHA256, constant-time compare) |
| `uuid` (`v4`) | idempotency keys |
| `futures-util` | the pagination `Stream` |

Dev only: `tokio` (macros, runtime) and `wiremock` (a local mock server; the tests never touch
the network). `Cargo.lock` is committed.

## Differences from the conventions

- **Per-call options live on the accessor**, not as a trailing argument:
  `client.emails().with_options(RequestOptions::new()...).send(&email)` instead of
  `send(params, options)`. Every method would otherwise take an extra argument that is almost
  always empty. Cancellation is Rust's own: drop the future.
- **Path, body and query are separate arguments**: `method(path_values…, body?, params?)`, with
  a typed body (`…Request` / component model) and a typed `…Params` for the query string
  (operations with a query never also take a body).
- **Method and resource names are snake_case** (`cancelScheduled` → `cancel_scheduled`,
  `draftFeedback` → `draft_feedback()`); auto-pagers are `<method>_stream`.
- **Errors are one enum, not classes.** `ApiError.kind` (`ErrorKind`) stands in for the
  per-status classes, with one extra kind, `Quota` (402 and quota / policy codes on a 429), so
  callers can tell "wait" from "stop" without reading codes. `Error::Connection` /
  `Error::Timeout` are the connection / timeout errors; `Error::code()` returns the
  conventions' client-side codes.
- **Two-step results are `Confirmable<T>`** (an enum: `Done` / `Pending`) rather than a
  union or a flag on the result model, so the compiler makes you handle the pending case.
  The 409 `confirm_required` is its own `Error` variant whose `kind()` is `Conflict`.
- **`Page::has_next()`** instead of a `has_more` method, because `has_more` is a field of
  page-style answers.
- Wire field names are snake_case as the API sends them; the only renames are Rust keywords
  (`type` → `r#type`, `override` → `r#override`) and `extra_fields` for unknown fields.
  Method names that are keywords are raw identifiers too: `folders.move` is
  `client.folders().r#move(body)`.

## License

MIT

## About this repository

This repository is a read-only mirror. The Rampsend Rust SDK is developed in Rampsend's main
repository and copied here automatically on every change, so the code you see is exactly what
we ship. Generated folders are written from the Rampsend API description (`spec/` when present);
please don't edit them by hand.

- **Bugs and ideas:** open an issue here. We read every one.
- **Pull requests:** welcome as a way to show a fix. We port it into the main repository and
  credit you; the pull request itself is then closed, because the next sync would overwrite it.
- **Security issues:** never open a public issue. See [SECURITY.md](SECURITY.md).
