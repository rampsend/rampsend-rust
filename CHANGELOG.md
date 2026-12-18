# Changelog

All notable changes to this crate are listed here, in the
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) style. Versions follow SemVer.

## [Unreleased] - 0.1.0

First version of the official Rust client (not published yet).

### Added

- `Rampsend` client (`Rampsend::new(key)`, `Rampsend::from_env()`, `Rampsend::builder()`): API key
  from the constructor or `RAMPSEND_API_KEY`, base URL from the builder or `RAMPSEND_BASE_URL`,
  timeouts, retries (capped at 5), client-wide extra headers, response size limit, proxy and
  extra root certificates.
- Every API operation (308, API version `API_VERSION`) as a typed async method named after the
  shared manifest (`emails.batch.send` → `client.emails().batch().send(..)`, delete verbs are
  `remove`), generated from `sdks/spec/manifest.json`; models keep unknown fields and accept
  new enum values.
- Email sending: `SendEmail` builder, `emails().send`, `batch().send` with the
  `batch_validation` option, `get`, `list` + `list_stream`, `update` (reschedule), `cancel`,
  `cancel_scheduled`, `attachments().create`, inline / uploaded attachments.
- Per-call `RequestOptions`: idempotency key, timeout, retries, extra headers, and the header
  options operations declare (`batch_validation`, `if_match`), refused where not declared.
- Errors with `status()`, `code()` (incl. `network_error` / `timeout` / `invalid_response` /
  `payload_too_large`), `message()`, `request_id()`, `errors()` (field pointers) and
  `retry_after()`, `is_conflict()`, `confirm_token()`.
- Two-step operations return `Confirmable<T>`: `Pending(ConfirmationRequest)` for the 202
  answer (summary, warnings, counts, `confirm_token`, `expires_at`, `action_required`) or
  `Done(T)`; the same method takes `confirm_token` for the second call, which the SDK never
  makes by itself. A 409 `confirm_required` (connected apps) is `Error::ConfirmationRequired`,
  a conflict (`kind()` = `Conflict`) with the token readable.
- New resources and operations (120): templates, campaigns, forms, stores, migrations,
  imports, folders, verifications, inbox domains, `threads.get` / `list`, `threads.claim`,
  inbox messages (`get`, `get_raw`, attachments), suppressions `list` / `get` /
  `batch().add`, `profiles.remove`, `segments.remove`, `account.get_usage` / `get_stats` /
  `get_health`.
- CSV downloads (`imports().get_results_csv`, `migrations().get_issues_csv`): `Accept:
  text/csv`, returned as a `String`, size-capped; errors still parsed as JSON problems.
- Long poll (`inboxes().wait_for_messages`): each attempt's timeout is the wait asked for
  (default 25 s, at most 50 s) + 15 s unless a per-call timeout is set.
- Numeric choices (e.g. a form experiment's `confidence` 0.9 / 0.95 / 0.99) are plain `f64` /
  `i64`, never enums; string choices stay `String`.
- Narrow retries: only `rate_limited`, `recipient_rate_limited`, `service_unavailable`,
  `idempotency_conflict` (Retry-After ≤ 60 s), plus 5xx / network errors for retry-safe calls;
  quota and policy codes never. Automatic idempotency keys reused across retries.
- Pagination: `Page<T>` and auto-paging streams for cursor listings and the page-style
  `profiles.list`, stopping after 10,000 pages.
- Webhook verification: `webhooks::verify(payload, headers, secret)` / `Webhook` (Standard
  Webhooks, rotation, `Rampsend-Signature` fallback, raw bytes or text only),
  `WebhookVerificationError`.
- Security defaults: HTTPS only, no redirects, OS root certificates, key redaction, header and
  path injection checks, request bodies over 4,000,000 bytes refused before sending.
- Examples: `send-email`, `batch`, `webhook-verify`.

### Security

- Round 4 (cross-SDK security review): two-step return types come from the manifest's
  `confirm_status` (only 202 operations return `Confirmable`; 409 operations return their plain
  type and raise `Error::ConfirmationRequired`, also for a 2xx with a `confirm_token` or
  `held: true`); pagination reads `pagination.items` (`forms.submissions.list` →
  `submissions`); a 3xx is code `unexpected_redirect` and never retried; an oversized error
  answer is never retried; header values (extra headers, `if_match`, idempotency keys) are
  printable ASCII and at most 8 KB; stricter base URLs (printable ASCII, valid host and port,
  no dot segments, exactly the three local hosts for http) and a check that each request URL
  is base path + encoded path on the base origin; `deepObject` keys can't be empty or hold
  `[` / `]`; `Webhook::tolerance` (0 < t ≤ 1 h) and `max_body_bytes` (1 B – 64 MB) now return
  `Result` and refuse other values (`InvalidOption`), at most 20 signature entries are read,
  and a body parse error never quotes the body; key redaction shows only `rs_live_` /
  `rs_test_` / `rs_` + the last four characters; `ApiError`'s `Debug` hides a `confirm_token`,
  and a 409 carrying one is always `ConfirmationRequired`; the generator also checks header
  options, property names, `$ref`s, pagination fields and `confirm_status`, with a larger
  malicious-manifest self-test.

- Decode errors give the position only, never a quote from the answer (serde's messages can
  contain addresses or names); CSV text never appears in errors.
- The generator refuses a path whose placeholders don't match its path parameters (every
  value goes through the one-segment encoder), a two-step operation without a
  `confirm_token` parameter, and unknown `response_format` / malformed `long_poll` values.

### Security (independent review)

- A campaign send held for approval (`held: true`, 202 without a token) was decoded as a
  finished send; it is now `Confirmable::Pending` with `held`, `review_url` and `approval_id`
  (`is_held()`), and `confirm_token()` is `None` for it. A confirmation or held answer from an
  operation that isn't two-step is an error, never a success.
- A 503 without a code is no longer retried for calls that aren't safe to repeat.
- A `Retry-After` that isn't a number of seconds (a date, a huge or negative value) no longer
  counts as absent: the call isn't retried.
- `Webhook::verify_at` no longer overflows on extreme `now` values.
- The generator refuses manifest names, paths, parameters and headers that could inject code
  into the generated source, escapes property names in `serde(rename)`, and turns descriptions
  into inert doc text (no code blocks that `cargo test` would run, no raw HTML).
