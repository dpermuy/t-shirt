/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Deciding whether a newer T-Shirt has been released.
//!
//! Every release on GitHub is tagged `v<version>-<build>`, where the build number counts up by
//! one with every release, and carries the app as a zip with its SHA-256 next to it.

use serde::Deserialize;

/// Where releases are published.
pub const RELEASES: &str = "https://api.github.com/repos/dpermuy/t-shirt/releases/latest";

/// A release that is newer than the running app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub tag: String,
    pub build: u32,
    /// Where to download the zipped app.
    pub archive: String,
    /// Where to download the SHA-256 of the zip.
    pub checksum: String,
    /// What the release says about itself.
    pub notes: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// The build number in a tag such as `v0.1.0-4`.
pub fn build_of_tag(tag: &str) -> Option<u32> {
    let (version, build) = tag.strip_prefix('v')?.rsplit_once('-')?;
    if version.is_empty() || build.starts_with('+') {
        return None;
    }
    build.parse().ok()
}

/// The update that GitHub's answer about the latest release offers to an app of build
/// `running_build`, if any. Build 0 is a build of somebody's own, which is never replaced.
pub fn update_from(latest_release: &str, running_build: u32) -> Option<Update> {
    if running_build == 0 {
        return None;
    }
    let release: Release = serde_json::from_str(latest_release).ok()?;
    if release.draft || release.prerelease {
        return None;
    }
    let build = build_of_tag(&release.tag_name)?;
    if build <= running_build {
        return None;
    }
    let url_of = |suffix: &str| {
        release
            .assets
            .iter()
            .find(|asset| asset.name.ends_with(suffix))
            .map(|asset| asset.browser_download_url.clone())
    };
    Some(Update {
        archive: url_of("-arm64.zip")?,
        checksum: url_of("-arm64.zip.sha256")?,
        tag: release.tag_name,
        notes: release.body.unwrap_or_default().trim().to_owned(),
        build,
    })
}

/// The SHA-256 in the output of `shasum -a 256`, in lower case.
pub fn checksum_in(text: &str) -> Option<String> {
    let checksum = text.split_whitespace().next()?;
    (checksum.len() == 64 && checksum.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| checksum.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> String {
        format!(
            r#"{{
                "tag_name": "{tag}",
                "draft": false,
                "prerelease": false,
                "body": "  - Faster scrolling\n",
                "assets": [
                    {{"name": "T-Shirt-{tag}-arm64.zip.sha256",
                      "browser_download_url": "https://example.com/{tag}.zip.sha256"}},
                    {{"name": "T-Shirt-{tag}-arm64.zip",
                      "browser_download_url": "https://example.com/{tag}.zip"}}
                ]
            }}"#
        )
    }

    #[test]
    fn reads_the_build_number_of_a_tag() {
        assert_eq!(build_of_tag("v0.1.0-4"), Some(4));
        assert_eq!(build_of_tag("v1.20.3-1234"), Some(1234));
        assert_eq!(build_of_tag("v0.1.0"), None);
        assert_eq!(build_of_tag("0.1.0-4"), None);
        assert_eq!(build_of_tag("v0.1.0-beta"), None);
        assert_eq!(build_of_tag("v-4"), None);
    }

    #[test]
    fn offers_a_newer_build() {
        assert_eq!(
            update_from(&release("v0.1.0-5"), 4),
            Some(Update {
                tag: "v0.1.0-5".into(),
                build: 5,
                archive: "https://example.com/v0.1.0-5.zip".into(),
                checksum: "https://example.com/v0.1.0-5.zip.sha256".into(),
                notes: "- Faster scrolling".into(),
            })
        );
    }

    #[test]
    fn offers_nothing_to_the_same_or_a_newer_build() {
        assert_eq!(update_from(&release("v0.1.0-5"), 5), None);
        assert_eq!(update_from(&release("v0.1.0-5"), 6), None);
    }

    #[test]
    fn never_replaces_a_build_of_your_own() {
        assert_eq!(update_from(&release("v0.1.0-5"), 0), None);
    }

    #[test]
    fn offers_nothing_without_both_files() {
        let without_checksum = r#"{"tag_name": "v0.1.0-5", "assets": [
            {"name": "T-Shirt-v0.1.0-5-arm64.zip", "browser_download_url": "https://example.com/a.zip"}
        ]}"#;
        assert_eq!(update_from(without_checksum, 4), None);
        assert_eq!(update_from(r#"{"tag_name": "v0.1.0-5"}"#, 4), None);
    }

    #[test]
    fn offers_nothing_unfinished() {
        let draft = release("v0.1.0-5").replace(r#""draft": false"#, r#""draft": true"#);
        assert_eq!(update_from(&draft, 4), None);
        let prerelease =
            release("v0.1.0-5").replace(r#""prerelease": false"#, r#""prerelease": true"#);
        assert_eq!(update_from(&prerelease, 4), None);
    }

    #[test]
    fn ignores_answers_that_are_not_releases() {
        assert_eq!(update_from("", 4), None);
        assert_eq!(
            update_from(r#"{"message": "API rate limit exceeded"}"#, 4),
            None
        );
    }

    #[test]
    fn reads_a_checksum() {
        let checksum = "a".repeat(64);
        assert_eq!(
            checksum_in(&format!("{checksum}  T-Shirt-v0.1.0-5-arm64.zip\n")),
            Some(checksum.clone())
        );
        assert_eq!(
            checksum_in(&format!("{}  x.zip", "A".repeat(64))),
            Some(checksum)
        );
        assert_eq!(checksum_in("abc  x.zip"), None);
        assert_eq!(checksum_in(&format!("{}  x.zip", "g".repeat(64))), None);
        assert_eq!(checksum_in(""), None);
    }
}
