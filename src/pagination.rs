//! Pagination: cursor style (`next_cursor`) and page style (`page` + `has_more`).

use std::collections::{HashSet, VecDeque};
use std::future::Future;

use futures_util::stream::{self, BoxStream, StreamExt};
use serde::{Deserialize, Serialize};

use crate::error::Error;

/// Auto-pagers stop after this many pages (a guard against a server that never ends).
pub const MAX_PAGES: u32 = 10_000;

/// One page of a paginated listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Page<T> {
    /// The items of this page.
    #[serde(default = "Vec::new")]
    pub data: Vec<T>,
    /// Cursor-style listings: pass this back to get the next page; `None` on the last page.
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Page-style listings: whether there's a page after this one.
    #[serde(default)]
    pub has_more: Option<bool>,
    /// Other fields of the answer (e.g. `page`).
    #[serde(flatten)]
    pub extra_fields: serde_json::Map<String, serde_json::Value>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Page {
            data: Vec::new(),
            next_cursor: None,
            has_more: None,
            extra_fields: Default::default(),
        }
    }
}

impl<T> Page<T> {
    /// Whether there's a next page (`has_more`, else a non-empty `next_cursor`).
    pub fn has_next(&self) -> bool {
        self.has_more
            .unwrap_or_else(|| self.next_cursor.as_deref().is_some_and(|c| !c.is_empty()))
    }
}

struct State<F, T, P> {
    fetch: F,
    next: P,
    seen: HashSet<String>,
    buf: VecDeque<T>,
    pages: u32,
    done: bool,
    pending: Option<Error>,
}

impl<F, T, P> State<F, T, P> {
    fn new(fetch: F, next: P) -> Self {
        State {
            fetch,
            next,
            seen: HashSet::new(),
            buf: VecDeque::new(),
            pages: 0,
            done: false,
            pending: None,
        }
    }

    /// The next buffered item or pending error; `None` when a page must be fetched first.
    fn ready(&mut self) -> Option<Option<Result<T, Error>>> {
        if let Some(item) = self.buf.pop_front() {
            return Some(Some(Ok(item)));
        }
        if let Some(e) = self.pending.take() {
            return Some(Some(Err(e)));
        }
        if self.done {
            return Some(None);
        }
        if self.pages >= MAX_PAGES {
            self.done = true;
            return Some(Some(Err(Error::TooManyPages(MAX_PAGES))));
        }
        self.pages += 1;
        None
    }
}

/// Streams every item of a cursor-style listing, fetching pages on demand (the first with
/// `start`). Stops after the page without a `next_cursor`, fails with
/// [`Error::PaginationLoop`] if a cursor comes back twice and with [`Error::TooManyPages`] past
/// [`MAX_PAGES`].
pub(crate) fn stream_cursor<T, F, Fut>(start: Option<String>, fetch: F) -> BoxStream<'static, Result<T, Error>>
where
    T: Send + 'static,
    F: FnMut(Option<String>) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Page<T>, Error>> + Send + 'static,
{
    let mut state = State::new(fetch, start.clone());
    if let Some(c) = start {
        state.seen.insert(c);
    }
    stream::unfold(state, |mut st| async move {
        loop {
            if let Some(out) = st.ready() {
                return out.map(|r| (r, st));
            }
            match (st.fetch)(st.next.clone()).await {
                Err(e) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
                Ok(page) => {
                    st.buf.extend(page.data);
                    match page.next_cursor.filter(|c| !c.is_empty()) {
                        None => st.done = true,
                        Some(c) => {
                            if !st.seen.insert(c.clone()) {
                                st.done = true;
                                st.pending = Some(Error::PaginationLoop);
                            }
                            st.next = Some(c);
                        }
                    }
                }
            }
        }
    })
    .boxed()
}

/// Streams every item of a page-style listing: page `start` (else 1), then the next one while
/// `has_more` is true; fails with [`Error::TooManyPages`] past [`MAX_PAGES`].
pub(crate) fn stream_pages<T, F, Fut>(start: Option<i64>, fetch: F) -> BoxStream<'static, Result<T, Error>>
where
    T: Send + 'static,
    F: FnMut(i64) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Page<T>, Error>> + Send + 'static,
{
    let state = State::new(fetch, start.unwrap_or(1).max(1));
    stream::unfold(state, |mut st| async move {
        loop {
            if let Some(out) = st.ready() {
                return out.map(|r| (r, st));
            }
            match (st.fetch)(st.next).await {
                Err(e) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
                Ok(page) => {
                    let more = page.has_more == Some(true) && !page.data.is_empty();
                    st.buf.extend(page.data);
                    if more {
                        st.next = st.next.saturating_add(1);
                    } else {
                        st.done = true;
                    }
                }
            }
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn cursor_stream_stops_after_max_pages() {
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let s = stream_cursor::<u32, _, _>(None, move |_| {
            let n = c.fetch_add(1, Ordering::SeqCst);
            async move {
                Ok(Page {
                    data: vec![],
                    next_cursor: Some(format!("c{n}")),
                    ..Page::default()
                })
            }
        });
        let out: Vec<_> = s.collect().await;
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], Err(Error::TooManyPages(MAX_PAGES))));
        assert_eq!(calls.load(Ordering::SeqCst), MAX_PAGES);
    }

    #[tokio::test]
    async fn page_stream_stops_after_max_pages() {
        let s = stream_pages::<u32, _, _>(None, |n| async move {
            Ok(Page {
                data: vec![n as u32],
                has_more: Some(true),
                ..Page::default()
            })
        });
        let out: Vec<_> = s.collect().await;
        assert_eq!(out.len(), MAX_PAGES as usize + 1);
        assert_eq!(out[0].as_ref().unwrap(), &1);
        assert!(matches!(out.last().unwrap(), Err(Error::TooManyPages(_))));
    }
}
