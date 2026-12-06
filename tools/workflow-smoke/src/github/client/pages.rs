//! Pagination for counted and uncounted GitHub listings.

use serde::de::DeserializeOwned;

use crate::github::GitHubError;

use super::request::{CountedPage, ensure_complete, is_last_page};
use super::transport::Transport;

/// The page size used for every list request.
pub(super) const PAGE_SIZE: usize = 100;
/// The largest number of pages a listing follows.
const MAX_LIST_PAGES: u32 = 10;

impl Transport {
    /// Follow every page of an uncounted array listing.
    ///
    /// The last permitted page is probed once more: a listing that exactly
    /// fills the cap is complete, while a non-empty probe proves more pages
    /// exist and the listing cannot be trusted.
    pub(super) async fn paged_array<T>(&self, base: &str) -> Result<Vec<T>, GitHubError>
    where
        T: DeserializeOwned,
    {
        let mut items = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let path = format!("{base}&page={page}");
            let mut batch: Vec<T> = self.get_json(&path).await?;
            let count = batch.len();
            items.append(&mut batch);
            if count < PAGE_SIZE {
                return Ok(items);
            }
        }
        let probe = format!("{base}&page={}", MAX_LIST_PAGES + 1);
        let extra: Vec<T> = self.get_json(&probe).await?;
        if extra.is_empty() {
            Ok(items)
        } else {
            Err(GitHubError::TooManyPages {
                path: base.to_owned(),
                pages: MAX_LIST_PAGES,
            })
        }
    }

    /// Follow every page of a counted listing and refuse an incomplete result.
    pub(super) async fn paged<T>(&self, base: &str) -> Result<Vec<T::Item>, GitHubError>
    where
        T: CountedPage + DeserializeOwned,
    {
        let mut items = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let path = format!("{base}&page={page}");
            let response: T = self.get_json(&path).await?;
            let total = response.total_ref();
            let page_len = response.into_items();
            let count = page_len.len();
            items.extend(page_len);
            let collected = len_as_u64(&items);
            if is_last_page(collected, total, count) {
                ensure_complete(base, collected, total)?;
                return Ok(items);
            }
        }
        Err(GitHubError::TooManyPages {
            path: base.to_owned(),
            pages: MAX_LIST_PAGES,
        })
    }
}

/// The length of a listing collected so far, as GitHub's count type.
fn len_as_u64<T>(items: &[T]) -> u64 {
    u64::try_from(items.len()).unwrap_or(u64::MAX)
}
