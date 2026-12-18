//! Environment fallbacks (its own test binary: it changes process environment variables).

use rampsend::Rampsend;

#[test]
fn key_and_base_url_from_the_environment() {
    std::env::set_var("RAMPSEND_API_KEY", "rs_test_from_env_0000000000000000");
    std::env::set_var("RAMPSEND_BASE_URL", "http://localhost:4010/api/v1");
    let client = Rampsend::from_env().unwrap();
    assert_eq!(client.base_url(), "http://localhost:4010/api/v1");
    let client = Rampsend::new("rs_test_explicit_000000000000000000").unwrap();
    assert_eq!(client.base_url(), "http://localhost:4010/api/v1");
    // An explicit base URL wins; an insecure one from the environment is refused like any other.
    let client = Rampsend::builder()
        .base_url("https://app.rampsend.com/api/v1")
        .build()
        .unwrap();
    assert_eq!(client.base_url(), "https://app.rampsend.com/api/v1");
    std::env::set_var("RAMPSEND_BASE_URL", "http://example.com/api/v1");
    assert!(Rampsend::from_env().is_err());
    std::env::remove_var("RAMPSEND_BASE_URL");
    assert_eq!(
        Rampsend::from_env().unwrap().base_url(),
        "https://app.rampsend.com/api/v1"
    );
}
