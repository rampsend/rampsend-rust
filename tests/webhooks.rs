//! Webhook verification against the shared test vectors.

use std::collections::HashMap;
use std::time::Duration;

use rampsend::webhooks::{Webhook, WebhookVerificationError};
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/webhook-vectors.json")).unwrap()
}

#[test]
fn shared_vectors() {
    let v = vectors();
    let wh = Webhook::new(v["secret"].as_str().unwrap())
        .unwrap()
        .tolerance(Duration::from_secs(v["tolerance_seconds"].as_u64().unwrap()))
        .unwrap();
    let now = v["now"].as_i64().unwrap();
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let headers = vec![
            ("webhook-id", c["id"].as_str().unwrap()),
            ("webhook-timestamp", c["timestamp"].as_str().unwrap()),
            ("webhook-signature", c["signature"].as_str().unwrap()),
        ];
        let res = wh.verify_at(c["body"].as_str().unwrap().as_bytes(), &headers, now);
        assert_eq!(res.is_ok(), c["valid"].as_bool().unwrap(), "{name}: {res:?}");
        if let Ok(ev) = res {
            assert_eq!(ev.id, c["id"].as_str().unwrap());
            assert_eq!(ev.event_type.as_deref(), Some("email.delivered"));
            assert_eq!(ev.data["to"], "ada@example.com");
        }
    }
}

fn valid_case() -> (Webhook, i64, Value) {
    let v = vectors();
    let wh = Webhook::new(v["secret"].as_str().unwrap()).unwrap();
    let now = v["now"].as_i64().unwrap();
    let c = v["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "valid")
        .unwrap()
        .clone();
    (wh, now, c)
}

#[test]
fn rampsend_signature_fallback() {
    let v = vectors();
    let (wh, now, c) = valid_case();
    let body = c["body"].as_str().unwrap().as_bytes();
    let header = v["rampsend_signature_header_example"].as_str().unwrap();
    let headers = [
        ("Webhook-Id", c["id"].as_str().unwrap()),
        ("Rampsend-Signature", header),
    ];
    wh.verify_at(body, &headers, now).unwrap();

    // Several v1 values while rotating: any match is enough.
    let rotated = format!(
        "t=1797609600,v1=Qwoxn22Mm1wi/L5xY238hA06OqmCuFlc4ivm+PXy9LM=,{}",
        &header[13..]
    );
    let headers = [
        ("webhook-id", c["id"].as_str().unwrap()),
        ("rampsend-signature", rotated.as_str()),
    ];
    wh.verify_at(body, &headers, now).unwrap();

    // The id is still required.
    let headers = [("rampsend-signature", header)];
    assert_eq!(
        wh.verify_at(body, &headers, now).unwrap_err(),
        WebhookVerificationError::MissingHeader("webhook-id")
    );

    // Tampered body fails.
    let headers = [
        ("webhook-id", c["id"].as_str().unwrap()),
        ("rampsend-signature", header),
    ];
    assert_eq!(
        wh.verify_at(b"{}", &headers, now).unwrap_err(),
        WebhookVerificationError::SignatureMismatch
    );

    // Missing timestamp.
    let headers = [
        ("webhook-id", c["id"].as_str().unwrap()),
        ("rampsend-signature", "v1=abc"),
    ];
    assert_eq!(
        wh.verify_at(body, &headers, now).unwrap_err(),
        WebhookVerificationError::MalformedSignature
    );
}

#[test]
fn header_lookup_is_case_insensitive_for_every_container() {
    let (wh, now, c) = valid_case();
    let body = c["body"].as_str().unwrap().as_bytes();
    let mut map = HashMap::new();
    map.insert("WEBHOOK-ID".to_string(), c["id"].as_str().unwrap().to_string());
    map.insert(
        "Webhook-Timestamp".to_string(),
        c["timestamp"].as_str().unwrap().to_string(),
    );
    map.insert(
        "webhook-SIGNATURE".to_string(),
        c["signature"].as_str().unwrap().to_string(),
    );
    wh.verify_at(body, &map, now).unwrap();

    let mut hm = reqwest::header::HeaderMap::new();
    hm.insert("Webhook-Id", c["id"].as_str().unwrap().parse().unwrap());
    hm.insert("Webhook-Timestamp", c["timestamp"].as_str().unwrap().parse().unwrap());
    hm.insert("Webhook-Signature", c["signature"].as_str().unwrap().parse().unwrap());
    wh.verify_at(body, &hm, now).unwrap();
}

#[test]
fn missing_and_malformed_headers() {
    let (wh, now, c) = valid_case();
    let body = c["body"].as_str().unwrap().as_bytes();
    let id = c["id"].as_str().unwrap();
    let ts = c["timestamp"].as_str().unwrap();
    let sig = c["signature"].as_str().unwrap();

    let no_id = [("webhook-timestamp", ts), ("webhook-signature", sig)];
    assert_eq!(
        wh.verify_at(body, &no_id, now).unwrap_err(),
        WebhookVerificationError::MissingHeader("webhook-id")
    );
    let no_ts = [("webhook-id", id), ("webhook-signature", sig)];
    assert_eq!(
        wh.verify_at(body, &no_ts, now).unwrap_err(),
        WebhookVerificationError::MissingHeader("webhook-timestamp")
    );
    let no_sig = [("webhook-id", id), ("webhook-timestamp", ts)];
    assert!(wh.verify_at(body, &no_sig, now).is_err());
    let empty_id = [
        ("webhook-id", ""),
        ("webhook-timestamp", ts),
        ("webhook-signature", sig),
    ];
    assert!(wh.verify_at(body, &empty_id, now).is_err());
    let neg_ts = [
        ("webhook-id", id),
        ("webhook-timestamp", "-1797609600"),
        ("webhook-signature", sig),
    ];
    assert_eq!(
        wh.verify_at(body, &neg_ts, now).unwrap_err(),
        WebhookVerificationError::InvalidTimestamp
    );
    let garbage = [
        ("webhook-id", id),
        ("webhook-timestamp", ts),
        ("webhook-signature", "v1,!!!notbase64"),
    ];
    assert_eq!(
        wh.verify_at(body, &garbage, now).unwrap_err(),
        WebhookVerificationError::SignatureMismatch
    );
}

#[test]
fn body_size_cap_and_json() {
    let (wh, now, c) = valid_case();
    let headers = [
        ("webhook-id", c["id"].as_str().unwrap()),
        ("webhook-timestamp", c["timestamp"].as_str().unwrap()),
        ("webhook-signature", c["signature"].as_str().unwrap()),
    ];
    let wh_small = wh.clone().max_body_bytes(10).unwrap();
    assert!(matches!(
        wh_small.verify_at(c["body"].as_str().unwrap().as_bytes(), &headers, now),
        Err(WebhookVerificationError::PayloadTooLarge { limit: 10 })
    ));
    let big = vec![b' '; 2 * 1024 * 1024];
    assert!(matches!(
        wh.verify_at(&big, &headers, now),
        Err(WebhookVerificationError::PayloadTooLarge { .. })
    ));
}

#[test]
fn secrets() {
    assert!(Webhook::new("whsec_").is_err());
    assert!(Webhook::new("whsec_not base64!").is_err());
    assert!(Webhook::new("whsec_c2hvcnQ=").is_err(), "too short");
    let wh = Webhook::new("whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
    assert!(!format!("{wh:?}").contains("AAECAw"));
}

#[test]
fn verify_function_takes_raw_text_or_bytes() {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    let secret_bytes = [7u8; 32];
    let secret = format!(
        "whsec_{}",
        base64::engine::general_purpose::STANDARD.encode(secret_bytes)
    );
    let body = r#"{"type":"email.delivered","created_at":"2026-12-18T00:00:00Z","data":{"to":"ada@example.com"}}"#;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&secret_bytes).unwrap();
    mac.update(format!("msg_1.{ts}.{body}").as_bytes());
    let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    let headers = HashMap::from([
        ("Webhook-Id".to_string(), "msg_1".to_string()),
        ("Webhook-Timestamp".to_string(), ts),
        ("Webhook-Signature".to_string(), format!("v1,AAAA v1,{sig}")),
    ]);
    let ev = rampsend::webhooks::verify(body, &headers, &secret).unwrap();
    assert_eq!(ev.event_type.as_deref(), Some("email.delivered"));
    rampsend::webhooks::verify(body.as_bytes(), &headers, &secret).unwrap();
    rampsend::webhooks::verify(&body.to_string(), &headers, &secret).unwrap();
    rampsend::webhooks::verify(&body.as_bytes().to_vec(), &headers, &secret).unwrap();
    // Re-serialized JSON (different bytes) fails, and the error never shows the secret.
    let reserialized = serde_json::to_string_pretty(&serde_json::from_str::<Value>(body).unwrap()).unwrap();
    let err = rampsend::webhooks::verify(&reserialized, &headers, &secret).unwrap_err();
    assert_eq!(err, WebhookVerificationError::SignatureMismatch);
    assert!(!format!("{err} {err:?}").contains(&secret[6..]));
    let err: rampsend::Error = err.into();
    assert!(matches!(err, rampsend::Error::WebhookVerification(_)));
}

#[test]
fn extreme_clock_values_never_panic() {
    let wh = Webhook::new("whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
    let headers = [
        ("webhook-id", "msg_1"),
        ("webhook-timestamp", "999999999999999"),
        ("webhook-signature", "v1,AAAA"),
    ];
    for now in [i64::MIN, -1, 0, i64::MAX] {
        assert_eq!(
            wh.verify_at(b"{}", &headers[..], now).unwrap_err(),
            rampsend::webhooks::WebhookVerificationError::TimestampOutOfTolerance
        );
    }
}

#[test]
fn verifier_settings_are_bounded() {
    let wh = || Webhook::new("whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
    for bad in [Duration::ZERO, Duration::from_secs(3601), Duration::MAX] {
        assert!(matches!(
            wh().tolerance(bad),
            Err(WebhookVerificationError::InvalidOption(_))
        ));
    }
    assert!(wh().tolerance(Duration::from_secs(1)).is_ok());
    assert!(wh().tolerance(Duration::from_secs(3600)).is_ok());
    for bad in [0, usize::MAX, 64 * 1024 * 1024 + 1] {
        assert!(matches!(
            wh().max_body_bytes(bad),
            Err(WebhookVerificationError::InvalidOption(_))
        ));
    }
    assert!(wh().max_body_bytes(64 * 1024 * 1024).is_ok());
}

#[test]
fn at_most_twenty_signature_entries_are_read() {
    let (wh, now, c) = valid_case();
    let good = c["signature"].as_str().unwrap();
    // 20 entries with the right one last: accepted.
    let twenty = format!("{} {good}", vec!["v1,AAAA"; 19].join(" "));
    let headers = [
        ("webhook-id", c["id"].as_str().unwrap()),
        ("webhook-timestamp", c["timestamp"].as_str().unwrap()),
        ("webhook-signature", twenty.as_str()),
    ];
    assert!(wh
        .verify_at(c["body"].as_str().unwrap().as_bytes(), &headers, now)
        .is_ok());
    // 21 entries (even non-v1 ones): refused before any is checked.
    for filler in ["v1,AAAA", "v2,AAAA"] {
        let many = format!("{} {good}", vec![filler; 20].join(" "));
        let headers = [
            ("webhook-id", c["id"].as_str().unwrap()),
            ("webhook-timestamp", c["timestamp"].as_str().unwrap()),
            ("webhook-signature", many.as_str()),
        ];
        assert_eq!(
            wh.verify_at(c["body"].as_str().unwrap().as_bytes(), &headers, now)
                .unwrap_err(),
            WebhookVerificationError::MalformedSignature
        );
    }
    let fallback = format!(
        "t={},{}",
        c["timestamp"].as_str().unwrap(),
        vec!["v1=AAAA"; 21].join(",")
    );
    let headers = [
        ("webhook-id", c["id"].as_str().unwrap()),
        ("rampsend-signature", fallback.as_str()),
    ];
    assert_eq!(
        wh.verify_at(c["body"].as_str().unwrap().as_bytes(), &headers, now)
            .unwrap_err(),
        WebhookVerificationError::MalformedSignature
    );
}

#[test]
fn errors_never_hold_the_secret_the_signature_or_the_body() {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    let secret_bytes = [9u8; 32];
    let b64 = base64::engine::general_purpose::STANDARD.encode(secret_bytes);
    let secret = format!("whsec_{b64}");
    let wh = Webhook::new(&secret).unwrap();
    let body = "not json: ada@example.com";
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&secret_bytes).unwrap();
    mac.update(format!("msg_1.100.{body}").as_bytes());
    let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    let good = format!("v1,{sig}");
    let headers = [
        ("webhook-id", "msg_1"),
        ("webhook-timestamp", "100"),
        ("webhook-signature", good.as_str()),
    ];
    // A signed body that isn't JSON: the error names the position, never the content.
    let err = wh.verify_at(body, &headers, 100).unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(matches!(err, WebhookVerificationError::InvalidPayload(_)));
    assert!(!text.contains("ada@example.com"), "{text}");
    // A wrong signature: the expected one never appears.
    let headers = [
        ("webhook-id", "msg_1"),
        ("webhook-timestamp", "100"),
        ("webhook-signature", "v1,AAAA"),
    ];
    let err = wh.verify_at(body, &headers, 100).unwrap_err();
    let text = format!("{err} {err:?} {wh:?}");
    assert!(!text.contains(&sig) && !text.contains(&b64), "{text}");
}
