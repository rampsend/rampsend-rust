//! Official Rust client for the [Rampsend](https://rampsend.com) email API.
//!
//! ```no_run
//! use rampsend::{Rampsend, SendEmail};
//!
//! # async fn run() -> Result<(), rampsend::Error> {
//! let client = Rampsend::from_env()?; // RAMPSEND_API_KEY
//! let sent = client
//!     .emails()
//!     .send(
//!         &SendEmail::new("Acme <billing@acme.com>", "ada@example.com", "Your receipt")
//!             .html("<p>Thanks for your order.</p>"),
//!     )
//!     .await?;
//! println!("queued {:?}", sent.id);
//! # Ok(())
//! # }
//! ```
//!
//! Every API operation is an async method on a resource accessor (`client.emails()`,
//! `client.profiles()`, `client.threads().notes()`, …), named after the API reference
//! (`emails.batch.send` is `client.emails().batch().send(..)`). Errors come back as [`Error`].
//! Two-step operations return [`Confirmable`]: `Pending` (202, a summary + `confirm_token` for a
//! person to approve) or `Done`; smaller destructive calls made by connected apps can fail with
//! the conflict [`Error::ConfirmationRequired`] (409). The SDK never confirms by itself.
//! Webhook payloads are verified with [`webhooks::verify`] / [`webhooks::Webhook`].
//!
//! Use the client on servers only: an API key must never ship to a browser or an app.

#![forbid(unsafe_code)]
#![warn(missing_debug_implementations)]

mod client;
mod confirm;
mod emails;
mod error;
pub mod generated;
mod pagination;
pub(crate) mod path;
pub(crate) mod query;
pub(crate) mod transport;
mod types;
pub mod webhooks;

pub use client::{Rampsend, RampsendBuilder, RequestOptions, DEFAULT_BASE_URL, MAX_REQUEST_BODY_BYTES, VERSION};
pub use confirm::Confirmable;
pub use emails::{BatchValidation, SendEmail};
pub use error::{ApiError, ConfirmationRequest, ConfirmationRequired, Error, ErrorKind, FieldError};
pub use generated::models::*;
pub use generated::resources::*;
pub use generated::API_VERSION;
pub use pagination::{Page, MAX_PAGES};
pub use types::OneOrMany;
pub use webhooks::WebhookVerificationError;

/// Result type used by every call of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Compiles the README's examples as doc tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
