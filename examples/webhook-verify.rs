//! Verifies one webhook delivery. Your web framework gives you the raw body and the headers;
//! this example reads the body from stdin and the three headers from the environment:
//!
//! ```sh
//! RAMPSEND_WEBHOOK_SECRET=whsec_... WEBHOOK_ID=msg_... WEBHOOK_TIMESTAMP=1766000000 \
//!   WEBHOOK_SIGNATURE='v1,...' cargo run --example webhook-verify < body.json
//! ```

use std::io::Read;

fn main() {
    let secret = std::env::var("RAMPSEND_WEBHOOK_SECRET").expect("set RAMPSEND_WEBHOOK_SECRET (whsec_…)");

    // The RAW bytes, exactly as received: never parse and re-serialize the JSON first.
    let mut body = Vec::new();
    std::io::stdin()
        .read_to_end(&mut body)
        .expect("read the body from stdin");

    let header = |name: &str| std::env::var(name).unwrap_or_default();
    let headers = [
        ("webhook-id", header("WEBHOOK_ID")),
        ("webhook-timestamp", header("WEBHOOK_TIMESTAMP")),
        ("webhook-signature", header("WEBHOOK_SIGNATURE")),
    ];

    match rampsend::webhooks::verify(&body, &headers, &secret) {
        Ok(event) => {
            // Deliveries can repeat: skip event.id values you've already handled.
            println!("verified {} {:?}: {}", event.id, event.event_type, event.data);
        }
        Err(err) => {
            // Answer 400 and do nothing else with the payload.
            eprintln!("refused: {err}");
            std::process::exit(1);
        }
    }
}
