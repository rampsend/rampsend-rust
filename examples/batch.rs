//! Sends a batch of emails, letting valid ones go out when others are refused. Run with:
//!
//! ```sh
//! RAMPSEND_API_KEY=rs_test_... cargo run --example batch
//! ```

use rampsend::{BatchEmail, BatchValidation, Rampsend, RequestOptions};

#[tokio::main]
async fn main() -> Result<(), rampsend::Error> {
    let client = Rampsend::from_env()?;

    let emails = vec![
        BatchEmail::new("Acme <hello@acme.com>", "ada@example.com", "Welcome, Ada").text("Hi Ada!"),
        BatchEmail::new("Acme <hello@acme.com>", "grace@example.com", "Welcome, Grace").text("Hi Grace!"),
    ];

    // One Idempotency-Key covers the whole batch: a retry never sends it twice. Use your own
    // key (e.g. from your job id) to make retries safe across processes too.
    let result = client
        .emails()
        .batch()
        .with_options(
            RequestOptions::new()
                .batch_validation(BatchValidation::Permissive)
                .idempotency_key("welcome-batch-2026-12-18"),
        )
        .send(&emails)
        .await?;

    for (i, sent) in result.data.iter().enumerate() {
        match sent {
            Some(sent) => println!("#{i}: queued {:?}", sent.id),
            None => println!("#{i}: refused"),
        }
    }
    for problem in result.errors.unwrap_or_default() {
        println!("{:?}: {:?}", problem.pointer, problem.detail);
    }
    Ok(())
}
