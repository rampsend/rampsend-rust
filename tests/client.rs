//! Behaviour of the hand-written core against a local mock server (no real network).

use std::time::Duration;

use futures_util::StreamExt;
use rampsend::{
    BatchEmail, BatchValidation, EmailsUpdateRequest, Error, ErrorKind, Rampsend, RequestOptions, SendEmail,
};
use serde_json::json;
use wiremock::matchers::{header, header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const KEY: &str = "rs_test_0123456789abcdefghijSECRETwxyz";

async fn setup() -> (MockServer, Rampsend) {
    let server = MockServer::start().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(format!("{}/api/v1", server.uri()))
        .build()
        .unwrap();
    (server, client)
}

fn json_resp(status: u16, body: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.to_string(), "application/json")
}

fn problem(status: u16, code: &str, detail: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(
        json!({"type": "https://rampsend.com/problems/x", "title": "Problem", "status": status,
               "detail": detail, "code": code, "error": "legacy message", "instance": "req_instance_1"})
        .to_string(),
        "application/problem+json",
    )
}

fn api(e: &Error) -> &rampsend::ApiError {
    e.as_api().unwrap_or_else(|| panic!("expected an API error, got {e:?}"))
}

#[tokio::test]
async fn send_email_sets_headers_and_body() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/emails"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .and(header("accept", "application/json"))
        .and(header("content-type", "application/json"))
        .and(header("user-agent", format!("rampsend-rust/{}", rampsend::VERSION).as_str()))
        .and(header_exists("idempotency-key"))
        .respond_with(json_resp(200, json!({"id": "e1", "status": "queued", "data": [{"id": "e1", "to": "ada@example.com", "status": "queued", "brand_new_field": 1}]})))
        .expect(1)
        .mount(&server)
        .await;

    let email = SendEmail::new("Acme <billing@acme.com>", "ada@example.com", "Hi")
        .html("<p>Hello</p>")
        .add_tag("order", "123")
        .attachments(vec![rampsend::Attachment::from_bytes("a.txt", b"hello")]);
    let res = client.emails().send(&email).await.unwrap();
    assert_eq!(res.id.as_deref(), Some("e1"));
    assert_eq!(res.data[0].status, "queued");
    assert_eq!(res.data[0].extra_fields.get("brand_new_field"), Some(&json!(1)));

    let reqs = server.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(
        body,
        json!({"from": "Acme <billing@acme.com>", "to": "ada@example.com", "subject": "Hi", "html": "<p>Hello</p>",
               "tags": {"order": "123"}, "attachments": [{"filename": "a.txt", "content": "aGVsbG8="}]})
    );
    let key = reqs[0].headers.get("idempotency-key").unwrap().to_str().unwrap();
    assert!(uuid_v4_like(key), "{key}");
    let ua = reqs[0].headers.get("user-agent").unwrap().to_str().unwrap();
    assert_eq!(ua, format!("rampsend-rust/{}", rampsend::VERSION));
}

fn reschedule() -> EmailsUpdateRequest {
    EmailsUpdateRequest::new("2027-01-01T00:00:00Z")
}

fn uuid_v4_like(s: &str) -> bool {
    s.len() == 36 && s.as_bytes()[14] == b'4' && s.chars().filter(|c| *c == '-').count() == 4
}

#[tokio::test]
async fn to_accepts_a_list_and_batch_sets_validation_header() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/emails/batch"))
        .and(header("x-batch-validation", "permissive"))
        .respond_with(json_resp(
            200,
            json!({"data": [null, {"data": []}], "errors": [{"pointer": "#/0/to", "detail": "bad"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let emails = vec![
        BatchEmail::new("a@acme.com", vec!["x@example.com", "y@example.com"], "One"),
        BatchEmail::new("a@acme.com", "z@example.com", "Two").text("hi"),
    ];
    let res = client
        .emails()
        .batch()
        .with_options(RequestOptions::new().batch_validation(BatchValidation::Permissive))
        .send(&emails)
        .await
        .unwrap();
    assert_eq!(res.data.len(), 2);
    assert!(res.data[0].is_none());
    let reqs = server.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body[0]["to"], json!(["x@example.com", "y@example.com"]));
}

#[tokio::test]
async fn problem_json_maps_to_api_error() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/emails/e1"))
        .respond_with(
            ResponseTemplate::new(422)
                .insert_header("x-request-id", "req_abc")
                .set_body_raw(
                    json!({"title": "Invalid", "detail": "to is invalid", "code": "validation_error", "error": "x",
                           "errors": [{"pointer": "#/to/1", "detail": "not an address"}]})
                    .to_string(),
                    "application/problem+json",
                ),
        )
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    let a = api(&err);
    assert_eq!(a.kind, ErrorKind::Validation);
    assert_eq!(a.status, 422);
    assert_eq!(a.code.as_deref(), Some("validation_error"));
    assert_eq!(a.message, "to is invalid");
    assert_eq!(a.title.as_deref(), Some("Invalid"));
    assert_eq!(a.request_id.as_deref(), Some("req_abc"));
    assert_eq!(a.errors[0].pointer, "#/to/1");
    assert_eq!(err.errors()[0].detail, "not an address");
    assert_eq!(err.status(), Some(422));
    assert_eq!(err.code(), Some("validation_error"));
    assert_eq!(err.message(), "to is invalid");
    assert_eq!(err.request_id(), Some("req_abc"));
    assert!(a.body.is_some());
}

#[tokio::test]
async fn status_kinds() {
    let cases = [
        (401, "invalid_api_key", ErrorKind::Authentication),
        (403, "missing_scope", ErrorKind::Permission),
        (404, "not_found", ErrorKind::NotFound),
        (409, "email_locked", ErrorKind::Conflict),
        (400, "invalid_body", ErrorKind::Validation),
        (413, "payload_too_large", ErrorKind::Validation),
        (415, "unsupported_media_type", ErrorKind::Validation),
        (402, "allowance_exhausted", ErrorKind::Quota),
        (429, "daily_limit_reached", ErrorKind::Quota),
        (418, "teapot", ErrorKind::Other),
    ];
    for (status, code, kind) in cases {
        let (server, client) = setup().await;
        Mock::given(method("PATCH"))
            .respond_with(problem(status, code, "nope"))
            .mount(&server)
            .await;
        let err = client.emails().update("e1", &reschedule()).await.unwrap_err();
        let a = api(&err);
        assert_eq!(a.kind, kind, "{status}");
        assert_eq!(a.message, "nope");
        assert_eq!(
            a.request_id.as_deref(),
            Some("req_instance_1"),
            "falls back to instance"
        );
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "{status} must not be retried"
        );
    }
}

#[tokio::test]
async fn non_json_error_body() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404).set_body_string("<html>x</html>"))
        .mount(&server)
        .await;
    let err = client.emails().get("x").await.unwrap_err();
    assert_eq!(api(&err).kind, ErrorKind::NotFound);
    assert!(api(&err).body.is_none());
}

#[tokio::test]
async fn confirmation_required_409_is_surfaced_and_never_resent() {
    let (server, client) = setup().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/suppressions/ada%40example.com"))
        .respond_with(json_resp(
            409,
            json!({"code": "confirm_required", "error": "Confirm first", "action_required": "show the summary",
                   "summary": ["Remove ada@example.com"], "warnings": ["They may get mail again"],
                   "counts": {"emails": 1}, "confirm_token": "ctok_secret_value", "expires_at": "2026-12-18T16:10:00Z",
                   "confirmed": false}),
        ))
        .mount(&server)
        .await;
    let err = client
        .suppressions()
        .remove("ada@example.com", &Default::default())
        .await
        .unwrap_err();
    match &err {
        Error::ConfirmationRequired(c) => {
            assert_eq!(c.status, 409);
            assert_eq!(c.summary, vec!["Remove ada@example.com"]);
            assert_eq!(c.warnings, vec!["They may get mail again"]);
            assert_eq!(c.confirm_token, "ctok_secret_value");
            assert_eq!(c.expires_at.as_deref(), Some("2026-12-18T16:10:00Z"));
            assert_eq!(c.counts, Some(json!({"emails": 1})));
            assert_eq!(c.action_required.as_deref(), Some("show the summary"));
            assert!(!format!("{c:?}").contains("ctok_secret_value"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(err.kind(), Some(ErrorKind::Conflict));
    assert_eq!(err.confirm_token(), Some("ctok_secret_value"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn confirm_required_on_a_non_two_step_2xx_is_never_a_success() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/events"))
        .respond_with(json_resp(
            202,
            json!({"code": "confirm_required", "error": "Confirm", "summary": ["a"], "confirm_token": "t"}),
        ))
        .mount(&server)
        .await;
    let err = client.events().track(&Default::default()).await.unwrap_err();
    assert!(matches!(err, Error::ConfirmationRequired(ref c) if c.status == 202 && c.confirm_token == "t"));
    assert_eq!(err.code(), Some("confirm_required"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn two_step_202_is_a_pending_result_and_is_never_confirmed_by_the_sdk() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/campaigns/c1/send"))
        .respond_with(json_resp(
            202,
            json!({"action_required": "Show the summary, then repeat with confirm_token.",
                   "summary": ["Send \"Spring sale\" to 1,204 people now"], "warnings": ["2 lists left out"],
                   "counts": {"recipients": 1204}, "confirm_token": "ctok_campaign_secret",
                   "expires_at": "2026-12-18T16:10:00Z", "confirmed": false,
                   "preview": {"id": "c1", "recipients": 1204}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let res = client.campaigns().send("c1", None).await.unwrap();
    assert!(res.is_pending());
    assert!(!res.is_done());
    assert_eq!(res.confirm_token(), Some("ctok_campaign_secret"));
    let req = res.pending().unwrap();
    assert_eq!(req.status, 202);
    assert_eq!(req.code, "confirm_required");
    assert_eq!(req.summary, vec!["Send \"Spring sale\" to 1,204 people now"]);
    assert_eq!(req.warnings, vec!["2 lists left out"]);
    assert_eq!(req.counts, Some(json!({"recipients": 1204})));
    assert_eq!(req.expires_at.as_deref(), Some("2026-12-18T16:10:00Z"));
    assert_eq!(
        req.action_required.as_deref(),
        Some("Show the summary, then repeat with confirm_token.")
    );
    assert_eq!(req.body["preview"]["recipients"], 1204);
    assert!(!format!("{res:?}").contains("ctok_campaign_secret"));
    assert!(res.clone().into_done().is_none());
    assert!(res.into_result().is_err());
    // Only the first call was made: nothing chained the confirmation.
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn two_step_second_call_carries_the_confirm_token() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/campaigns/c1/send"))
        .and(wiremock::matchers::body_json(json!({"confirm_token": "ctok_1"})))
        .respond_with(json_resp(
            200,
            json!({"id": "c1", "status": "sending", "recipients": 1204}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let body = rampsend::CampaignSendRequest::new().confirm_token("ctok_1");
    let res = client.campaigns().send("c1", Some(&body)).await.unwrap();
    assert!(res.is_done());
    assert_eq!(res.confirm_token(), None);
    let done = res.into_done().unwrap();
    assert_eq!(done.id, "c1");
    assert_eq!(done.recipients, 1204);

    // Query-style confirmation (DELETE): the token goes in the query string.
    Mock::given(method("DELETE"))
        .and(path("/api/v1/segments/s%2F1"))
        .and(query_param("confirm_token", "ctok_2"))
        .respond_with(json_resp(200, json!({"id": "s/1", "deleted": true})))
        .expect(1)
        .mount(&server)
        .await;
    let res = client
        .segments()
        .remove("s/1", &rampsend::SegmentsRemoveParams::new().confirm_token("ctok_2"))
        .await
        .unwrap();
    assert!(res.is_done());
}

#[tokio::test]
async fn two_step_plain_202_without_a_token_is_done() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/migrations/m1/start"))
        .respond_with(json_resp(202, json!({"id": "m1", "status": "running"})))
        .mount(&server)
        .await;
    let res = client.migrations().start("m1", &Default::default()).await.unwrap();
    assert!(res.is_done());
}

#[tokio::test]
async fn confirm_required_409_is_a_conflict_with_a_readable_token() {
    let (server, client) = setup().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/templates/t1"))
        .respond_with(json_resp(
            409,
            json!({"code": "confirm_required", "error": "Confirm first", "summary": ["Delete template"],
                   "confirm_token": "ctok_409", "confirmed": false}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let err = client.templates().remove("t1", &Default::default()).await.unwrap_err();
    assert_eq!(err.kind(), Some(ErrorKind::Conflict));
    assert!(err.is_conflict());
    assert_eq!(err.status(), Some(409));
    assert_eq!(err.code(), Some("confirm_required"));
    assert_eq!(err.confirm_token(), Some("ctok_409"));
    assert_eq!(err.confirmation().unwrap().summary, vec!["Delete template"]);
    assert!(!format!("{err:?}").contains("ctok_409"));
    assert!(!err.to_string().contains("ctok_409"));
}

#[tokio::test]
async fn text_answers_are_returned_as_strings() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/imports/i%3F1/results.csv"))
        .and(header("accept", "text/csv"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw("row,email,reason\n2,ada@example.com,invalid\n", "text/csv"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let csv = client.imports().get_results_csv("i?1").await.unwrap();
    assert_eq!(csv, "row,email,reason\n2,ada@example.com,invalid\n");

    // Errors from a text operation are JSON problems.
    Mock::given(method("GET"))
        .and(path("/api/v1/migrations/m1/issues.csv"))
        .respond_with(problem(404, "not_found", "No such migration"))
        .mount(&server)
        .await;
    let err = client.migrations().get_issues_csv("m1").await.unwrap_err();
    assert_eq!(api(&err).kind, ErrorKind::NotFound);
    assert_eq!(err.code(), Some("not_found"));
    assert_eq!(err.message(), "No such migration");
}

#[tokio::test]
async fn text_answers_are_size_capped_and_never_in_errors() {
    let server = MockServer::start().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(format!("{}/api/v1", server.uri()))
        .max_response_bytes(64)
        .build()
        .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/imports/big/results.csv"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("secret@example.com,".repeat(20), "text/csv"))
        .mount(&server)
        .await;
    let err = client.imports().get_results_csv("big").await.unwrap_err();
    assert!(matches!(err, Error::ResponseTooLarge { limit: 64 }));
    Mock::given(method("GET"))
        .and(path("/api/v1/imports/bin/results.csv"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(vec![b'a', 0xff, b'@'], "text/csv"))
        .mount(&server)
        .await;
    let err = client.imports().get_results_csv("bin").await.unwrap_err();
    assert!(matches!(err, Error::Decode(_)));
    assert!(!format!("{err:?}").contains('@'));
}

#[tokio::test]
async fn long_poll_attempts_get_the_wait_plus_a_margin() {
    let server = MockServer::start().await;
    // A client-wide timeout shorter than the server's answer time.
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(format!("{}/api/v1", server.uri()))
        .timeout(Duration::from_millis(300))
        .max_retries(0)
        .build()
        .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/inboxes/in1/wait"))
        .and(query_param("timeout", "1"))
        .respond_with(
            json_resp(200, json!({"messages": [], "cursor": "c2", "timed_out": true}))
                .set_delay(Duration::from_millis(900)),
        )
        .mount(&server)
        .await;
    let params = rampsend::InboxesWaitForMessagesParams::new().timeout(1);
    let res = client.inboxes().wait_for_messages("in1", &params).await.unwrap();
    assert_eq!(res.cursor, "c2");
    assert!(res.timed_out);
    // A per-call timeout wins over the long-poll stretch.
    let err = client
        .inboxes()
        .with_options(RequestOptions::new().timeout(Duration::from_millis(200)))
        .wait_for_messages("in1", &params)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err:?}");
    // Other operations keep the client's timeout.
    Mock::given(method("GET"))
        .and(path("/api/v1/inboxes/in1"))
        .respond_with(json_resp(200, json!({})).set_delay(Duration::from_millis(900)))
        .mount(&server)
        .await;
    let err = client.inboxes().get("in1").await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err:?}");
}

#[tokio::test]
async fn after_cursor_pagination_on_a_new_list() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/templates"))
        .and(query_param("after", "cur_2"))
        .respond_with(json_resp(200, json!({"data": [{"id": "t3"}], "next_cursor": null})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/templates"))
        .respond_with(json_resp(
            200,
            json!({"data": [{"id": "t1"}, {"id": "t2"}], "next_cursor": "cur_2"}),
        ))
        .mount(&server)
        .await;
    let items: Vec<_> = client.templates().list_stream(&Default::default()).collect().await;
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|i| i.is_ok()));
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].url.query(), None);
    assert_eq!(reqs[1].url.query(), Some("after=cur_2"));
}

#[tokio::test]
async fn plain_202_is_success() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/events"))
        .respond_with(json_resp(202, json!({"accepted": true})))
        .mount(&server)
        .await;
    let v = client.events().track(&Default::default()).await.unwrap();
    assert_eq!(v["accepted"], json!(true));
}

#[tokio::test]
async fn retries_rate_limited_with_retry_after_and_reuses_idempotency_key() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/emails"))
        .respond_with(problem(429, "rate_limited", "slow down").insert_header("retry-after", "1"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/emails"))
        .respond_with(json_resp(200, json!({"data": []})))
        .with_priority(2)
        .mount(&server)
        .await;
    let started = std::time::Instant::now();
    client
        .emails()
        .send(&SendEmail::new("a@acme.com", "b@example.com", "s"))
        .await
        .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(900), "Retry-After honoured");
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[0].headers.get("idempotency-key"),
        reqs[1].headers.get("idempotency-key")
    );
}

#[tokio::test]
async fn caller_idempotency_key_is_used_and_validated() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(header("idempotency-key", "order-42"))
        .respond_with(json_resp(200, json!({"data": []})))
        .expect(1)
        .mount(&server)
        .await;
    let email = SendEmail::new("a@acme.com", "b@example.com", "s");
    client
        .emails()
        .with_options(RequestOptions::new().idempotency_key("order-42"))
        .send(&email)
        .await
        .unwrap();
    for bad in ["", " lead", "trail ", "flow:abc", "line\nbreak", &"x".repeat(256)] {
        let err = client
            .emails()
            .with_options(RequestOptions::new().idempotency_key(bad))
            .send(&email)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{bad:?}");
    }
    // An operation without idempotency support refuses a key instead of ignoring it.
    let err = client
        .lists()
        .with_options(RequestOptions::new().idempotency_key("k1"))
        .list()
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn quota_429_is_not_retried() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .respond_with(problem(429, "daily_limit_reached", "limit").insert_header("retry-after", "0"))
        .mount(&server)
        .await;
    let err = client
        .emails()
        .send(&SendEmail::new("a@acme.com", "b@example.com", "s"))
        .await
        .unwrap_err();
    assert_eq!(api(&err).kind, ErrorKind::Quota);
    assert_eq!(api(&err).retry_after, Some(Duration::from_secs(0)));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn long_retry_after_is_not_waited_for() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(problem(429, "rate_limited", "x").insert_header("retry-after", "120"))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert_eq!(api(&err).kind, ErrorKind::RateLimit);
    assert_eq!(api(&err).retry_after, Some(Duration::from_secs(120)));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn server_errors_retried_only_when_retry_safe() {
    // GET is retry-safe: 1 + 2 retries.
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(problem(500, "internal_error", "boom"))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert_eq!(api(&err).kind, ErrorKind::Server);
    assert_eq!(server.received_requests().await.unwrap().len(), 3);

    // PATCH without an idempotency key is not.
    let (server, client) = setup().await;
    Mock::given(method("PATCH"))
        .respond_with(problem(500, "internal_error", "boom"))
        .mount(&server)
        .await;
    client.emails().update("e1", &reschedule()).await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // 503 is retried even then.
    let (server, client) = setup().await;
    Mock::given(method("PATCH"))
        .respond_with(problem(503, "service_unavailable", "later"))
        .mount(&server)
        .await;
    client.emails().update("e1", &reschedule()).await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);

    // max_retries(0) disables retries.
    let (server, _) = setup().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(server.uri())
        .max_retries(0)
        .build()
        .unwrap();
    Mock::given(method("GET"))
        .respond_with(problem(503, "service_unavailable", "later"))
        .mount(&server)
        .await;
    client.emails().get("e1").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn idempotency_conflict_is_retried() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .respond_with(problem(409, "idempotency_conflict", "in flight").insert_header("retry-after", "0"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(json_resp(200, json!({"data": []})))
        .with_priority(2)
        .mount(&server)
        .await;
    client
        .emails()
        .send(&SendEmail::new("a@acme.com", "b@example.com", "s"))
        .await
        .unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[0].headers.get("idempotency-key"),
        reqs[1].headers.get("idempotency-key")
    );
}

#[tokio::test]
async fn redirects_are_refused_and_key_stays_home() {
    let other = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(json_resp(200, json!({})))
        .mount(&other)
        .await;
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", format!("{}/steal", other.uri()).as_str()))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert!(matches!(err, Error::Redirect { status: 302 }), "{err:?}");
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[test]
fn plain_http_is_refused_except_localhost() {
    for url in [
        "http://api.example.com/v1",
        "http://10.0.0.1/v1",
        "ftp://example.com",
        "not a url",
        "https://u:p@example.com",
    ] {
        let err = Rampsend::builder().api_key(KEY).base_url(url).build().unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{url}");
    }
    for url in [
        "http://localhost:1/api/v1",
        "http://127.0.0.1:1",
        "http://[::1]:1",
        "https://app.rampsend.com/api/v1",
    ] {
        Rampsend::builder().api_key(KEY).base_url(url).build().unwrap();
    }
}

#[test]
fn bad_keys_are_refused() {
    for key in [
        "",
        "rs_test_abc\r\nX-Evil: 1",
        "rs_test_ abc",
        "rs_test_abc\t",
        "rs_test_ü",
    ] {
        let err = Rampsend::new(key).unwrap_err();
        assert!(matches!(err, Error::Config(_)));
        assert!(!format!("{err} {err:?}").contains("abc"), "error must not echo the key");
    }
}

#[tokio::test]
async fn key_never_shows_in_debug_or_errors() {
    let client = Rampsend::new(KEY).unwrap();
    let dbg = format!("{client:?}");
    assert!(!dbg.contains("SECRET"), "{dbg}");
    assert!(dbg.contains("rs_test_…wxyz"), "{dbg}");
    let builder = format!("{:?}", Rampsend::builder().api_key(KEY));
    assert!(!builder.contains("SECRET"), "{builder}");

    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(problem(401, "invalid_api_key", "bad key"))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(!text.contains("SECRET"), "{text}");

    // Connection errors don't carry it either.
    let dead = Rampsend::builder()
        .api_key(KEY)
        .base_url("http://127.0.0.1:9")
        .max_retries(0)
        .build()
        .unwrap();
    let err = dead.emails().get("e1").await.unwrap_err();
    assert!(matches!(err, Error::Connection(_) | Error::Timeout));
    assert!(!format!("{err} {err:?}").contains("SECRET"));
}

#[tokio::test]
async fn extra_headers_are_checked() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(header("x-trace", "abc"))
        .respond_with(json_resp(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    client
        .emails()
        .with_options(RequestOptions::new().header("X-Trace", "abc"))
        .get("e1")
        .await
        .unwrap();
    for (n, v) in [
        ("Authorization", "Bearer other"),
        ("host", "evil.example"),
        ("X-A", "a\r\nb"),
        ("X-B\n", "v"),
        ("Idempotency-Key", "k"),
    ] {
        let err = client
            .emails()
            .with_options(RequestOptions::new().header(n, v))
            .get("e1")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{n}");
    }
}

#[tokio::test]
async fn path_values_are_one_encoded_segment() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(json_resp(200, json!({"id": "x"})))
        .mount(&server)
        .await;
    client.profiles().get("a/b").await.unwrap();
    client.profiles().get("../admin?x=1#f").await.unwrap();
    client.automations().emails().get("f 1", "n%2F").await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs[0].url.path(), "/api/v1/profiles/a%2Fb");
    assert_eq!(reqs[1].url.path(), "/api/v1/profiles/..%2Fadmin%3Fx%3D1%23f");
    assert!(reqs[1].url.query().is_none());
    assert_eq!(reqs[2].url.path(), "/api/v1/flows/f%201/messages/n%252F");
    assert!(matches!(
        client.profiles().get("").await.unwrap_err(),
        Error::InvalidArgument(_)
    ));
    assert!(matches!(
        client.profiles().get("..").await.unwrap_err(),
        Error::InvalidArgument(_)
    ));
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn query_params_including_deep_objects() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/emails"))
        .and(query_param("limit", "10"))
        .and(query_param("status", "delivered"))
        .and(query_param("tag[order]", "a&b"))
        .respond_with(json_resp(200, json!({"data": [], "next_cursor": null})))
        .expect(1)
        .mount(&server)
        .await;
    let params = rampsend::EmailsListParams::new()
        .limit(10)
        .status("delivered")
        .tag("order", "a&b");
    let page = client.emails().list(&params).await.unwrap();
    assert!(!page.has_next());
}

#[tokio::test]
async fn pagination_stream_walks_three_pages() {
    let (server, client) = setup().await;
    let email = |id: &str| json!({"id": id, "kind": "transactional", "category": "transactional", "to": "a@x.com", "from": "b@x.com", "status": "sent", "created_at": "2026-12-18T00:00:00Z"});
    Mock::given(method("GET"))
        .and(path("/api/v1/emails"))
        .and(query_param("cursor", "c2"))
        .respond_with(json_resp(
            200,
            json!({"data": [email("3"), email("4")], "next_cursor": "c3"}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/emails"))
        .and(query_param("cursor", "c3"))
        .respond_with(json_resp(200, json!({"data": [email("5")], "next_cursor": null})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/emails"))
        .and(|r: &Request| !r.url.query_pairs().any(|(k, _)| k == "cursor"))
        .respond_with(json_resp(
            200,
            json!({"data": [email("1"), email("2")], "next_cursor": "c2"}),
        ))
        .mount(&server)
        .await;

    let params = rampsend::EmailsListParams::new().limit(2);
    let ids: Vec<String> = client
        .emails()
        .list_stream(&params)
        .map(|r| r.unwrap().id)
        .collect()
        .await;
    assert_eq!(ids, vec!["1", "2", "3", "4", "5"]);
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3);
    assert!(reqs
        .iter()
        .all(|r| r.url.query_pairs().any(|(k, v)| k == "limit" && v == "2")));
}

#[tokio::test]
async fn pagination_stops_on_a_repeated_cursor() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/store-actions"))
        .respond_with(json_resp(200, json!({"data": [{"id": "s"}], "next_cursor": "same"})))
        .mount(&server)
        .await;
    let items: Vec<_> = client.store_actions().list_stream(&Default::default()).collect().await;
    assert_eq!(items.len(), 3, "two items then the loop error");
    assert!(items[0].is_ok() && items[1].is_ok());
    assert!(matches!(items[2], Err(Error::PaginationLoop)));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn timeouts() {
    let (server, client) = setup().await;
    Mock::given(method("PATCH"))
        .respond_with(json_resp(200, json!({})).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let err = client
        .emails()
        .with_options(RequestOptions::new().timeout(Duration::from_millis(200)))
        .update("e1", &reschedule())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err:?}");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "PATCH isn't retried after a timeout"
    );
}

#[tokio::test]
async fn response_size_is_capped() {
    let server = MockServer::start().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(server.uri())
        .max_response_bytes(1024)
        .build()
        .unwrap();
    Mock::given(method("GET"))
        .respond_with(json_resp(200, json!({"id": "x".repeat(4096)})))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert!(matches!(err, Error::ResponseTooLarge { limit: 1024 }), "{err:?}");
}

#[tokio::test]
async fn unknown_fields_and_enum_values_are_tolerated() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(json_resp(200, json!({"id": "e1", "status": "teleported", "kind": "hologram", "opens": 3, "subject": null, "future": {"a": 1}})))
        .mount(&server)
        .await;
    let email = client.emails().get("e1").await.unwrap();
    assert_eq!(email.status, "teleported");
    assert_eq!(email.subject, None);
    assert_eq!(email.opens, Some(3));
    assert_eq!(email.from, "", "missing required fields default instead of failing");
    assert_eq!(email.extra_fields["future"], json!({"a": 1}));
}

#[tokio::test]
async fn header_options_are_sent_only_where_declared() {
    let (server, client) = setup().await;
    Mock::given(method("PUT"))
        .and(path("/api/v1/flows/f1/draft"))
        .and(header("if-match", "2026-12-18T10:00:00Z"))
        .respond_with(json_resp(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    client
        .automations()
        .with_options(RequestOptions::new().if_match("2026-12-18T10:00:00Z"))
        .save_draft("f1", &Default::default())
        .await
        .unwrap();
    // Operations that don't declare the option refuse it instead of ignoring it.
    let err = client
        .emails()
        .with_options(RequestOptions::new().batch_validation(BatchValidation::Strict))
        .send(&SendEmail::new("a@acme.com", "b@example.com", "s"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    let err = client
        .emails()
        .batch()
        .with_options(RequestOptions::new().if_match("x"))
        .send(&[])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    // And they can't be smuggled in as plain headers.
    for name in ["X-Batch-Validation", "If-Match"] {
        let err = client
            .emails()
            .with_options(RequestOptions::new().header(name, "v"))
            .get("e1")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{name}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn bodies_over_the_limit_are_not_sent() {
    let (server, client) = setup().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(json_resp(200, json!({})))
        .mount(&server)
        .await;
    let html = "x".repeat(rampsend::MAX_REQUEST_BODY_BYTES);
    let err = client
        .emails()
        .send(&SendEmail::new("a@acme.com", "b@example.com", "s").html(html))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::RequestTooLarge { limit: 4_000_000, .. }),
        "{err:?}"
    );
    assert_eq!(err.code(), Some("payload_too_large"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn client_side_error_codes() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(json_resp(200, json!({})).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let err = client
        .emails()
        .with_options(RequestOptions::new().timeout(Duration::from_millis(100)).max_retries(0))
        .get("e1")
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("timeout"));
    assert_eq!(err.status(), None);

    let dead = Rampsend::builder()
        .api_key(KEY)
        .base_url("http://127.0.0.1:9")
        .max_retries(0)
        .build()
        .unwrap();
    let err = dead.emails().get("e1").await.unwrap_err();
    assert!(matches!(err.code(), Some("network_error" | "timeout")), "{err:?}");

    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert_eq!(err.code(), Some("invalid_response"));
}

#[tokio::test]
async fn retried_codes_and_caps() {
    // recipient_rate_limited is retried, even for a call that isn't retry-safe.
    let (server, client) = setup().await;
    Mock::given(method("PATCH"))
        .respond_with(problem(429, "recipient_rate_limited", "x").insert_header("retry-after", "0"))
        .mount(&server)
        .await;
    client.emails().update("e1", &reschedule()).await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);

    // A 503 without a code is reported as service_unavailable, but nobody said the request
    // wasn't applied: a call that isn't retry-safe is not repeated ...
    let (server, client) = setup().await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let err = client.emails().update("e1", &reschedule()).await.unwrap_err();
    assert_eq!(err.code(), Some("service_unavailable"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    // ... while a retry-safe one is.
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    client.emails().get("e1").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
    // A non-retry-safe campaign send isn't repeated on a bare 503 either.
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    client.campaigns().send("c1", None).await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // ... but not when the server asks for more than 60 seconds.
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(problem(503, "service_unavailable", "x").insert_header("retry-after", "61"))
        .mount(&server)
        .await;
    client.emails().get("e1").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // Policy / quota codes are final, whatever the status.
    for (status, code) in [
        (429, "plan_limit_reached"),
        (429, "trial_limit_reached"),
        (429, "scheduled_limit_reached"),
        (429, "agent_subscribe_limit"),
        (429, "upload_limit_reached"),
        (429, "fetch_limit_reached"),
        (402, "allowance_exhausted"),
    ] {
        let (server, client) = setup().await;
        Mock::given(method("GET"))
            .respond_with(problem(status, code, "x"))
            .mount(&server)
            .await;
        client.emails().get("e1").await.unwrap_err();
        assert_eq!(server.received_requests().await.unwrap().len(), 1, "{code}");
    }

    // max_retries is capped at 5.
    let server = MockServer::start().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(server.uri())
        .max_retries(50)
        .build()
        .unwrap();
    Mock::given(method("GET"))
        .respond_with(problem(429, "rate_limited", "x").insert_header("retry-after", "0"))
        .mount(&server)
        .await;
    client.emails().get("e1").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 6);
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(problem(429, "rate_limited", "x").insert_header("retry-after", "0"))
        .mount(&server)
        .await;
    client
        .emails()
        .with_options(RequestOptions::new().max_retries(99))
        .get("e1")
        .await
        .unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 6);
}

#[tokio::test]
async fn client_headers() {
    let server = MockServer::start().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(server.uri())
        .header("X-Tenant", "t1")
        .build()
        .unwrap();
    Mock::given(method("GET"))
        .and(header("x-tenant", "t1"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(json_resp(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    client.emails().get("e1").await.unwrap();
    for (n, v) in [
        ("Authorization", "Bearer x"),
        ("content-type", "text/plain"),
        ("User-Agent", "evil"),
        ("X-A", "a\nb"),
    ] {
        let err = Rampsend::builder()
            .api_key(KEY)
            .base_url(server.uri())
            .header(n, v)
            .build()
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{n}");
    }
}

#[tokio::test]
async fn page_style_pagination_increments_page_while_has_more() {
    let (server, client) = setup().await;
    for (page, ids, more) in [
        ("1", vec!["a", "b"], true),
        ("2", vec!["c"], true),
        ("3", vec!["d"], false),
    ] {
        let data: Vec<_> = ids
            .iter()
            .map(|id| json!({"id": id, "email": format!("{id}@example.com")}))
            .collect();
        Mock::given(method("GET"))
            .and(path("/api/v1/profiles"))
            .and(query_param("page", page))
            .respond_with(json_resp(
                200,
                json!({"data": data, "page": page.parse::<i64>().unwrap(), "has_more": more}),
            ))
            .mount(&server)
            .await;
    }
    let ids: Vec<String> = client
        .profiles()
        .list_stream(&rampsend::ProfilesListParams::new().limit(2))
        .map(|r| r.unwrap().id)
        .collect()
        .await;
    assert_eq!(ids, vec!["a", "b", "c", "d"]);
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
    let page = client
        .profiles()
        .list(&rampsend::ProfilesListParams::new().page(3))
        .await
        .unwrap();
    assert!(!page.has_next());
}

#[tokio::test]
async fn cursor_pagination_uses_the_manifest_param() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/segments/s1/profiles"))
        .and(query_param("after", "k2"))
        .respond_with(json_resp(200, json!({"data": [{"id": "2"}], "next_cursor": null})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/segments/s1/profiles"))
        .and(|r: &Request| !r.url.query_pairs().any(|(k, _)| k == "after"))
        .respond_with(json_resp(200, json!({"data": [{"id": "1"}], "next_cursor": "k2"})))
        .mount(&server)
        .await;
    let ids: Vec<String> = client
        .segments()
        .profiles()
        .list_stream("s1", &Default::default())
        .map(|r| r.unwrap().id)
        .collect()
        .await;
    assert_eq!(ids, vec!["1", "2"]);
}

#[test]
fn api_version_is_exposed() {
    assert_eq!(rampsend::API_VERSION.len(), 10);
}

#[tokio::test]
async fn unreadable_retry_after_is_never_retried() {
    // An HTTP date, a huge number or garbage is not "absent": the call is not repeated.
    for value in ["Wed, 21 Oct 2099 07:28:00 GMT", "99999999999", "soon", "-1"] {
        let (server, client) = setup().await;
        Mock::given(method("GET"))
            .respond_with(problem(429, "rate_limited", "x").insert_header("retry-after", value))
            .mount(&server)
            .await;
        let err = client.emails().get("e1").await.unwrap_err();
        assert_eq!(err.code(), Some("rate_limited"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1, "{value}");
    }
}

#[tokio::test]
async fn held_two_step_answer_is_pending_not_done() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/campaigns/c1/send"))
        .respond_with(json_resp(
            202,
            json!({"held": true, "status": "pending_approval", "approval_id": "a1",
                   "review_url": "https://app.rampsend.com/approvals/a1", "recipients": 1204}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let res = client.campaigns().send("c1", None).await.unwrap();
    assert!(res.is_pending(), "a held send must never look done: {res:?}");
    assert!(!res.is_done());
    assert!(res.is_held());
    assert_eq!(res.confirm_token(), None);
    let req = res.pending().unwrap();
    assert!(req.held);
    assert_eq!(req.code, "held");
    assert_eq!(req.approval_id.as_deref(), Some("a1"));
    assert_eq!(req.review_url.as_deref(), Some("https://app.rampsend.com/approvals/a1"));
    assert!(res.into_done().is_none());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn pending_or_held_2xx_on_a_non_two_step_operation_is_never_a_success() {
    for body in [
        json!({"held": true, "status": "pending_approval", "approval_id": "a1"}),
        json!({"summary": ["x"], "confirm_token": "tok_secret"}),
    ] {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/events"))
            .respond_with(json_resp(202, body.clone()))
            .mount(&server)
            .await;
        let err = client.events().track(&Default::default()).await.unwrap_err();
        assert!(matches!(err, Error::ConfirmationRequired(_)), "{body}: {err:?}");
        assert!(!format!("{err} {err:?}").contains("tok_secret"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[test]
fn generated_docs_hold_no_code_blocks_or_raw_html() {
    // `cargo test` compiles and runs code blocks in docs; manifest prose must never become one.
    let root = env!("CARGO_MANIFEST_DIR");
    for file in [
        "src/generated/models.rs",
        "src/generated/resources.rs",
        "src/generated/mod.rs",
    ] {
        let text = std::fs::read_to_string(format!("{root}/{file}")).unwrap();
        for (n, line) in text.lines().enumerate() {
            let Some(doc) = line.trim_start().strip_prefix("///") else {
                continue;
            };
            assert!(!doc.contains("```") && !doc.contains("~~~"), "{file}:{}: {line}", n + 1);
            assert!(
                !doc.starts_with("     "),
                "{file}:{}: indented code block: {line}",
                n + 1
            );
            // Outside code spans, no `<` (raw HTML) reaches rustdoc.
            for (i, part) in doc.split('`').enumerate() {
                assert!(i % 2 == 1 || !part.contains('<'), "{file}:{}: {line}", n + 1);
            }
        }
    }
}

#[test]
fn generator_refuses_unsafe_manifest_values() {
    // The generator's own self-test: code-injection attempts in the manifest are refused or
    // neutralised. Skipped when python3 isn't installed, and in the public mirror (the
    // generator lives only in the main repository).
    let root = env!("CARGO_MANIFEST_DIR");
    if !std::path::Path::new(&format!("{root}/codegen/generate.py")).exists() {
        return;
    }
    let out = match std::process::Command::new("python3")
        .args(["-I", &format!("{root}/codegen/generate.py"), "--self-test"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return,
    };
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---- Round 4: cross-SDK security review --------------------------------------------------

#[tokio::test]
async fn confirm_status_409_operations_return_their_plain_type() {
    // forms.remove is a 409-style two-step: a plain result, never `Confirmable`.
    let (server, client) = setup().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/forms/f1"))
        .respond_with(json_resp(200, json!({"deleted": true})))
        .expect(1)
        .mount(&server)
        .await;
    let done: rampsend::FormsRemoveResponse = client.forms().remove("f1", &Default::default()).await.unwrap();
    assert_eq!(done.deleted, Some(true));

    // Its OAuth answer: 409 confirm_required, an error with the token readable.
    let (server, client) = setup().await;
    Mock::given(method("DELETE"))
        .respond_with(json_resp(
            409,
            json!({"code": "confirm_required", "summary": ["Delete form"], "confirm_token": "ctok_409_secret"}),
        ))
        .mount(&server)
        .await;
    let err = client.forms().remove("f1", &Default::default()).await.unwrap_err();
    assert_eq!(err.confirm_token(), Some("ctok_409_secret"));
    assert!(!format!("{err} {err:?}").contains("ctok_409_secret"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn pending_2xx_on_a_409_style_operation_is_never_a_success() {
    // The real 202 body has no `code`; held answers have no token. Neither is "done" on an
    // operation that doesn't return `Confirmable`.
    for body in [
        json!({"summary": ["Delete form"], "confirm_token": "ctok_x_secret"}),
        json!({"code": "confirm_required", "confirm_token": "ctok_x_secret"}),
        json!({"held": true, "status": "pending_approval", "approval_id": "a1", "review_url": "https://app.rampsend.com/a/1"}),
    ] {
        for status in [200, 202] {
            let (server, client) = setup().await;
            Mock::given(method("DELETE"))
                .respond_with(json_resp(status, body.clone()))
                .mount(&server)
                .await;
            let err = client.forms().remove("f1", &Default::default()).await.unwrap_err();
            match &err {
                Error::ConfirmationRequired(c) => {
                    assert_eq!(c.status, status);
                    if c.held {
                        assert_eq!(c.approval_id.as_deref(), Some("a1"));
                        assert_eq!(c.review_url.as_deref(), Some("https://app.rampsend.com/a/1"));
                    }
                }
                other => panic!("{body}: {other:?}"),
            }
            assert!(!format!("{err} {err:?}").contains("ctok_x_secret"));
        }
    }
    // `confirmed: true` with a token is the second call's success.
    let (server, client) = setup().await;
    Mock::given(method("DELETE"))
        .respond_with(json_resp(
            200,
            json!({"deleted": true, "confirmed": true, "confirm_token": "t"}),
        ))
        .mount(&server)
        .await;
    assert!(client.forms().remove("f1", &Default::default()).await.is_ok());
}

#[tokio::test]
async fn held_202_without_a_code_on_a_202_operation_is_pending() {
    let (server, client) = setup().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v1/segments/s1"))
        .respond_with(json_resp(
            202,
            json!({"held": true, "status": "pending_approval", "approval_id": "ap_9", "review_url": "https://app.rampsend.com/r/9"}),
        ))
        .mount(&server)
        .await;
    let res = client.segments().remove("s1", &Default::default()).await.unwrap();
    assert!(res.is_pending() && res.is_held());
    let p = res.pending().unwrap();
    assert_eq!(p.approval_id.as_deref(), Some("ap_9"));
    assert_eq!(p.review_url.as_deref(), Some("https://app.rampsend.com/r/9"));
}

#[tokio::test]
async fn pagination_reads_the_manifest_items_key() {
    // forms.submissions.list keeps its items under `submissions`.
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/forms/f1/submissions"))
        .and(query_param("cursor", "c2"))
        .respond_with(json_resp(
            200,
            json!({"submissions": [{"id": "s3"}], "next_cursor": null}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/forms/f1/submissions"))
        .respond_with(json_resp(
            200,
            json!({"submissions": [{"id": "s1"}, {"id": "s2"}], "next_cursor": "c2"}),
        ))
        .mount(&server)
        .await;
    let page = client
        .forms()
        .submissions()
        .list("f1", &Default::default())
        .await
        .unwrap();
    assert_eq!(page.data.len(), 2);
    assert_eq!(page.data[0]["id"], "s1");
    let all: Vec<_> = client
        .forms()
        .submissions()
        .list_stream("f1", &Default::default())
        .collect::<Vec<_>>()
        .await;
    let ids: Vec<String> = all
        .into_iter()
        .map(|r| r.unwrap()["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["s1", "s2", "s3"]);

    // webhooks.deliveries.list uses `data`.
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/webhooks/w1/deliveries"))
        .respond_with(json_resp(200, json!({"data": [{"id": "d1"}], "next_cursor": null})))
        .mount(&server)
        .await;
    let page = client
        .webhooks()
        .deliveries()
        .list("w1", &Default::default())
        .await
        .unwrap();
    assert_eq!(page.data.len(), 1);
}

#[tokio::test]
async fn codeless_503_is_retried_only_when_retry_safe() {
    // POST without an idempotency key (campaigns.duplicate): not retry-safe.
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503).set_body_string("<html>down</html>"))
        .mount(&server)
        .await;
    let err = client.campaigns().duplicate("c1").await.unwrap_err();
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // GET: retry-safe, retried.
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let client = client.emails().with_options(RequestOptions::new().max_retries(1));
    client.get("e1").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 2);

    // `service_unavailable` from the server: retried even when not retry-safe.
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .respond_with(problem(503, "service_unavailable", "busy"))
        .mount(&server)
        .await;
    client
        .campaigns()
        .with_options(RequestOptions::new().max_retries(1))
        .duplicate("c1")
        .await
        .unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn redirects_are_never_retried_whatever_the_body_says() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("location", "https://elsewhere.example/")
                .set_body_raw(json!({"code": "rate_limited"}).to_string(), "application/json"),
        )
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert_eq!(err.code(), Some("unexpected_redirect"));
    assert_eq!(err.status(), Some(307));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn oversized_error_answers_are_never_retried() {
    let server = MockServer::start().await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(format!("{}/api/v1", server.uri()))
        .max_response_bytes(1024)
        .build()
        .unwrap();
    let big = json!({"code": "service_unavailable", "detail": "x".repeat(4096)});
    Mock::given(method("GET"))
        .respond_with(json_resp(503, big))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn idempotency_key_is_refused_where_not_accepted() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    // A key must never make an operation look retry-safe: refused before sending.
    let err = client
        .campaigns()
        .with_options(RequestOptions::new().idempotency_key("k-1").max_retries(3))
        .duplicate("c1")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn header_values_are_printable_ascii_and_bounded() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(json_resp(200, json!({})))
        .mount(&server)
        .await;
    let long = "a".repeat(8 * 1024 + 1);
    let bad_values = ["é", "a\u{7f}b", "a\rb", "a\nb", "a\0b", long.as_str()];
    for v in bad_values {
        let err = client
            .emails()
            .with_options(RequestOptions::new().header("x-trace", v))
            .get("e1")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{v:?}");
        // The same rules for header options.
        let err = client
            .automations()
            .with_options(RequestOptions::new().if_match(v))
            .save_draft("a1", &Default::default())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "if_match {v:?}");
        assert!(Rampsend::builder()
            .api_key(KEY)
            .base_url(format!("{}/api/v1", server.uri()))
            .header("x-trace", v)
            .build()
            .is_err());
    }
    for name in [
        "AuThOrIzAtIoN",
        "HOST",
        "Content-Type",
        "IDEMPOTENCY-KEY",
        "If-Match",
        "X-BATCH-VALIDATION",
        "User-Agent",
    ] {
        let err = client
            .emails()
            .with_options(RequestOptions::new().header(name, "x"))
            .get("e1")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{name}");
    }
    // Spaces and tabs are fine; 8 KB exactly is fine.
    let ok = "a".repeat(8 * 1024);
    for v in ["a b\tc", ok.as_str()] {
        client
            .emails()
            .with_options(RequestOptions::new().header("x-trace", v))
            .get("e1")
            .await
            .unwrap();
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn deep_object_keys_with_brackets_are_refused() {
    let (server, client) = setup().await;
    for key in ["", "a]", "a][b", "[x"] {
        let params = rampsend::EmailsListParams::new().tag(key, "v");
        let err = client.emails().list(&params).await.unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{key:?}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn api_error_debug_never_shows_a_confirm_token() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(json_resp(
            422,
            json!({"code": "validation_error", "confirm_token": "ctok_leak_secret"}),
        ))
        .mount(&server)
        .await;
    let err = client.emails().get("e1").await.unwrap_err();
    assert!(!format!("{err} {err:?}").contains("ctok_leak_secret"));
}

/// A raw HTTP/1.1 server for one connection: sends `head`, then `chunks` with `gap` between them.
async fn raw_server(
    head: &'static str,
    chunks: Vec<Vec<u8>>,
    gap: Duration,
) -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = requests.clone();
    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 8192];
            let _ = sock.read(&mut buf).await;
            counter.fetch_add(1, Ordering::SeqCst);
            let chunks = chunks.clone();
            tokio::spawn(async move {
                if sock.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                for c in &chunks {
                    if sock.write_all(c).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(gap).await;
                }
            });
        }
    });
    (format!("http://127.0.0.1:{}/api/v1", addr.port()), requests, task)
}

#[tokio::test]
async fn the_timeout_bounds_reading_the_body_too() {
    // Headers at once, then one byte every 300 ms of a 100-byte body: a 1 s attempt times out.
    let (base, _requests, task) = raw_server(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n",
        (0..100).map(|_| b" ".to_vec()).collect(),
        Duration::from_millis(300),
    )
    .await;
    let client = Rampsend::builder()
        .api_key(KEY)
        .base_url(base)
        .timeout(Duration::from_secs(1))
        .max_retries(0)
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    let err = client.emails().get("e1").await.unwrap_err();
    assert_eq!(err.code(), Some("timeout"), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    task.abort();
}

#[tokio::test]
async fn the_size_cap_stops_a_streamed_body() {
    // A chunked answer without a length, far over the cap (error body too): stopped early,
    // never retried.
    for head in [
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n",
        "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n",
    ] {
        let chunk = {
            let data = vec![b' '; 4096];
            let mut c = format!("{:x}\r\n", data.len()).into_bytes();
            c.extend_from_slice(&data);
            c.extend_from_slice(b"\r\n");
            c
        };
        let (base, requests, task) = raw_server(head, vec![chunk; 10_000], Duration::from_millis(1)).await;
        let client = Rampsend::builder()
            .api_key(KEY)
            .base_url(base)
            .max_response_bytes(16 * 1024)
            .timeout(Duration::from_secs(30))
            .max_retries(2)
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        let err = client.emails().get("e1").await.unwrap_err();
        // 10,000 chunks 1 ms apart would take 10 s; the cap stops after a few.
        assert!(started.elapsed() < Duration::from_secs(5), "{head}");
        if head.contains("200") {
            assert!(matches!(err, Error::ResponseTooLarge { .. }), "{err:?}");
        } else {
            assert_eq!(err.status(), Some(503));
        }
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1, "{head}");
        task.abort();
    }
}
