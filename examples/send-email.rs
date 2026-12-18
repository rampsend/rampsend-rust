//! Sends one email. Run with:
//!
//! ```sh
//! RAMPSEND_API_KEY=rs_test_... cargo run --example send-email -- you@example.com
//! ```

use rampsend::{Rampsend, SendEmail};

#[tokio::main]
async fn main() -> Result<(), rampsend::Error> {
    let client = Rampsend::from_env()?; // RAMPSEND_API_KEY (and RAMPSEND_BASE_URL when set)
    let to = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "delivered@example.com".into());

    let email = SendEmail::new("Acme <hello@acme.com>", to, "Your receipt")
        .html("<p>Thanks for your order.</p>")
        .text("Thanks for your order.")
        .add_tag("order_id", "1042");

    match client.emails().send(&email).await {
        Ok(sent) => println!("queued {:?} ({:?})", sent.id, sent.status),
        Err(err) => {
            // Limits and refusals are answers: report them, don't work around them.
            eprintln!(
                "not sent: {} (code {:?}, request {:?})",
                err.message(),
                err.code(),
                err.request_id()
            );
            for field in err.errors() {
                eprintln!("  {}: {}", field.pointer, field.detail);
            }
        }
    }
    Ok(())
}
