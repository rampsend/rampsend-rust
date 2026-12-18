//! The result of a two-step operation: done, or waiting for a person's go-ahead.

use crate::error::ConfirmationRequest;

/// What a two-step operation (campaign send / cancel / remove, profile and segment remove,
/// automation publish, …) answered.
///
/// The first call of a big action answers **202** with a summary and a `confirm_token`:
/// [`Confirmable::Pending`]. That is a success, not an error, but nothing happened yet. Show
/// [`ConfirmationRequest::summary`] (and warnings) to a person and, only once they agree, call
/// the same method again with the same arguments plus `confirm_token` in its params; that call
/// answers [`Confirmable::Done`]. The SDK never makes the second call by itself.
///
/// ```no_run
/// # use rampsend::{Rampsend, Confirmable, CampaignSendRequest};
/// # async fn run(client: Rampsend) -> Result<(), rampsend::Error> {
/// match client.campaigns().send("cmp_id", None).await? {
///     Confirmable::Pending(req) => {
///         for line in &req.summary {
///             println!("{line}");
///         }
///         // … later, after a person said yes:
///         let body = CampaignSendRequest::new().confirm_token(req.confirm_token.clone());
///         let sent = client.campaigns().send("cmp_id", Some(&body)).await?.into_done();
///         println!("{sent:?}");
///     }
///     Confirmable::Done(result) => println!("{result:?}"),
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
#[must_use = "a two-step operation may only be pending: check `is_pending()` / `confirm_token()`"]
pub enum Confirmable<T> {
    /// The action was applied; the operation's normal result.
    Done(T),
    /// Nothing happened yet: a person must agree to the summary, then repeat the call with
    /// `confirm_token`, or (when [`ConfirmationRequest::held`]) approve it in the app.
    Pending(Box<ConfirmationRequest>),
}

impl<T> Confirmable<T> {
    /// Whether the action is waiting for a confirmation.
    pub fn is_pending(&self) -> bool {
        matches!(self, Confirmable::Pending(_))
    }

    /// Whether the action was applied.
    pub fn is_done(&self) -> bool {
        matches!(self, Confirmable::Done(_))
    }

    /// The token to repeat the call with (pending only; `None` for a held action, which a
    /// person approves in the app instead).
    pub fn confirm_token(&self) -> Option<&str> {
        self.pending()
            .map(|c| c.confirm_token.as_str())
            .filter(|t| !t.is_empty())
    }

    /// Whether the action is held for a person's approval in the app
    /// ([`ConfirmationRequest::review_url`]); nothing happened yet.
    pub fn is_held(&self) -> bool {
        self.pending().is_some_and(|c| c.held)
    }

    /// The confirmation request (pending only).
    pub fn pending(&self) -> Option<&ConfirmationRequest> {
        match self {
            Confirmable::Pending(c) => Some(c),
            Confirmable::Done(_) => None,
        }
    }

    /// The result (done only).
    pub fn done(&self) -> Option<&T> {
        match self {
            Confirmable::Done(t) => Some(t),
            Confirmable::Pending(_) => None,
        }
    }

    /// The result, or `None` when the action is still pending.
    pub fn into_done(self) -> Option<T> {
        match self {
            Confirmable::Done(t) => Some(t),
            Confirmable::Pending(_) => None,
        }
    }

    /// `Ok(result)` when done, `Err(request)` when pending.
    pub fn into_result(self) -> Result<T, Box<ConfirmationRequest>> {
        match self {
            Confirmable::Done(t) => Ok(t),
            Confirmable::Pending(c) => Err(c),
        }
    }
}
