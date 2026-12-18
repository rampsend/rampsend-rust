//! Hand-written conveniences for the emails resource. The calls themselves are generated:
//! `emails().send`, `emails().batch().send`, `emails().get`, `emails().list` (+ `list_stream`),
//! `emails().update` (reschedule), `emails().cancel`, `emails().cancel_scheduled` and
//! `emails().attachments().create`.

use crate::generated::models::{Attachment, BatchEmail, SendEmailRequest};

/// An email to send: `SendEmail::new(from, to, subject).html(...)`.
///
/// `to` takes one address or a list (`"ada@example.com"`, `vec!["a@x.com", "b@x.com"]`).
pub type SendEmail = SendEmailRequest;

/// How a batch is checked (the `batch_validation` request option, `X-Batch-Validation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum BatchValidation {
    /// One invalid email refuses the whole batch (the server's default).
    #[default]
    Strict,
    /// Valid emails are sent; invalid ones are listed in `errors`.
    Permissive,
}

impl BatchValidation {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            BatchValidation::Strict => "strict",
            BatchValidation::Permissive => "permissive",
        }
    }
}

macro_rules! email_helpers {
    ($t:ty) => {
        impl $t {
            /// Adds one tag (`name` = letters, digits, `_` or `-`, ≤ 64; value ≤ 256 characters).
            pub fn add_tag(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
                self.tags
                    .get_or_insert_with(Default::default)
                    .insert(name.into(), value.into());
                self
            }

            /// Adds one custom email header (no line breaks; ≤ 20 headers).
            pub fn add_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
                self.headers
                    .get_or_insert_with(Default::default)
                    .insert(name.into(), value.into());
                self
            }
        }
    };
}

email_helpers!(SendEmailRequest);
email_helpers!(BatchEmail);

impl SendEmailRequest {
    /// Adds one attachment (batch emails can't carry attachments).
    pub fn add_attachment(mut self, attachment: Attachment) -> Self {
        self.attachments.get_or_insert_with(Vec::new).push(attachment);
        self
    }
}

impl Attachment {
    /// An attachment from bytes you already have (base64-encoded for you).
    pub fn from_bytes(filename: impl Into<String>, bytes: &[u8]) -> Self {
        use base64::Engine;
        Attachment::new()
            .filename(filename)
            .content(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    /// An attachment uploaded earlier with `emails().attachments().create(...)`.
    pub fn from_upload(attachment_id: impl Into<String>) -> Self {
        Attachment::new().attachment_id(attachment_id)
    }
}
