//! A release-and-asset baseline for proving a rehearsal published nothing.
//!
//! GitHub lists draft releases only to tokens with push access, so the hosted
//! `contents: read` token cannot see everything a workflow could create. The
//! baseline therefore records whether any draft was visible, and the caller
//! reports that limitation rather than claiming complete coverage.

use crate::github::{GitHubApi, GitHubError, Release};

/// The visible release and asset identifiers before a dispatch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReleaseBaseline {
    releases: Vec<u64>,
    assets: Vec<u64>,
    /// Whether any visible release was a draft.
    pub(crate) saw_drafts: bool,
}

impl ReleaseBaseline {
    /// Record the releases and assets currently visible to the token.
    pub(crate) fn capture(releases: &[Release]) -> Self {
        Self {
            releases: releases.iter().map(|release| release.id).collect(),
            assets: releases
                .iter()
                .flat_map(|release| &release.assets)
                .map(|asset| asset.id)
                .collect(),
            saw_drafts: releases.iter().any(|release| release.draft),
        }
    }

    /// Return the releases and assets that were not present at capture time.
    pub(crate) fn additions(&self, releases: &[Release]) -> Vec<String> {
        releases
            .iter()
            .flat_map(|release| self.release_additions(release))
            .collect()
    }

    fn release_additions(&self, release: &Release) -> Vec<String> {
        let mut additions = Vec::new();
        if !self.releases.contains(&release.id) {
            additions.push(format!("release {}", release.id));
        }
        additions.extend(
            release
                .assets
                .iter()
                .filter(|asset| !self.assets.contains(&asset.id))
                .map(|asset| format!("asset {} on release {}", asset.id, release.id)),
        );
        additions
    }

    /// Capture the releases currently visible to the token.
    ///
    /// # Errors
    ///
    /// Returns the API error when the releases cannot be listed.
    pub(crate) async fn capture_visible(api: &dyn GitHubApi) -> Result<Self, GitHubError> {
        let releases = api.list_releases().await?;
        Ok(Self::capture(&releases))
    }

    /// Read the current releases and describe any addition since capture.
    ///
    /// # Errors
    ///
    /// Returns the API error when the releases cannot be listed.
    pub(crate) async fn additions_now(
        &self,
        api: &dyn GitHubApi,
    ) -> Result<Vec<String>, GitHubError> {
        let releases = api.list_releases().await?;
        Ok(self.additions(&releases))
    }

    /// A note that states what the baseline could and could not see.
    pub(crate) fn visibility_note(&self) -> String {
        if self.saw_drafts {
            "the token can see draft releases; the release baseline covers them".to_owned()
        } else {
            "no draft release was visible; a token without push access cannot see drafts, \
             so draft coverage is limited to what this token can list"
                .to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    //! Baseline capture and addition tests.

    use super::ReleaseBaseline;
    use crate::github::{Release, ReleaseAsset};

    fn release(id: u64, draft: bool, assets: &[u64]) -> Release {
        Release {
            id,
            draft,
            assets: assets
                .iter()
                .map(|asset| ReleaseAsset { id: *asset })
                .collect(),
        }
    }

    #[test]
    fn a_new_release_and_asset_are_reported() {
        let baseline = ReleaseBaseline::capture(&[release(1, false, &[10])]);

        let additions =
            baseline.additions(&[release(1, false, &[10, 11]), release(2, true, &[20])]);

        assert_eq!(
            additions,
            vec![
                "asset 11 on release 1".to_owned(),
                "release 2".to_owned(),
                "asset 20 on release 2".to_owned()
            ]
        );
    }

    #[test]
    fn an_unchanged_listing_has_no_additions() {
        let baseline = ReleaseBaseline::capture(&[release(1, false, &[10])]);

        assert!(baseline.additions(&[release(1, false, &[10])]).is_empty());
    }

    #[test]
    fn draft_visibility_is_reported() {
        assert!(ReleaseBaseline::capture(&[release(2, true, &[])]).saw_drafts);
        assert!(!ReleaseBaseline::capture(&[release(1, false, &[])]).saw_drafts);
    }
}
