/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Deciding whether a newer T-Shirt has been released.
//!
//! Every release on GitHub is tagged `v<major>.<minor>.<patch>`, and carries the app as a zip
//! with its SHA-256 next to it. Small changes count up the patch, larger ones the minor and
//! major versions. The releases before 1.0.0 were tagged `v0.1.0-<build>` and told apart by
//! their build numbers, which count up by one with every release.

use serde::Deserialize;

/// Where releases are published.
pub const RELEASES: &str = "https://api.github.com/repos/dpermuy/t-shirt/releases/latest";

/// A release that is newer than the running app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub tag: String,
    /// The version that the app of the release has, such as `1.0.1`.
    pub version: String,
    /// The build number of a release from before 1.0.0, which was part of its tag.
    pub build: Option<u32>,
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

/// The app that is running.
#[derive(Clone, Copy, Debug)]
pub struct Running<'a> {
    /// Its version, such as `1.0.0`.
    pub version: &'a str,
    /// Its build number. Build 0 is a build of somebody's own, which is never replaced.
    pub build: u32,
}

/// A version such as `1.0.0`.
fn version_of(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// The version in a tag such as `v1.0.0`, and the build number of one such as `v0.1.0-4`.
pub fn release_of_tag(tag: &str) -> Option<([u32; 3], Option<u32>)> {
    let tag = tag.strip_prefix('v')?;
    match tag.split_once('-') {
        Some((version, build)) if !build.starts_with('+') => {
            Some((version_of(version)?, Some(build.parse().ok()?)))
        },
        Some(_) => None,
        None => Some((version_of(tag)?, None)),
    }
}

/// The update that GitHub's answer about the latest release offers to the running app, if any.
pub fn update_from(latest_release: &str, running: Running) -> Option<Update> {
    if running.build == 0 {
        return None;
    }
    let release: Release = serde_json::from_str(latest_release).ok()?;
    if release.draft || release.prerelease {
        return None;
    }
    let (version, build) = release_of_tag(&release.tag_name)?;
    let is_newer = (version, build.unwrap_or(0)) > (version_of(running.version)?, running.build);
    if !is_newer {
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
        version: version.map(|part| part.to_string()).join("."),
        build,
    })
}

impl Update {
    /// What changed, one change each. Releases list their changes, and then say things that
    /// somebody who has the app already does not need, such as how to install it.
    pub fn changes(&self) -> Vec<&str> {
        let changes = self.notes.lines().filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
        });
        changes
            .map(str::trim)
            // The change of the version itself says nothing new.
            .filter(|change| {
                let version = change.strip_prefix("Release ");
                !change.is_empty() && version.is_none_or(|version| version_of(version).is_none())
            })
            .collect()
    }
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

    const OLD: Running = Running {
        version: "0.1.0",
        build: 18,
    };
    const ONE: Running = Running {
        version: "1.0.0",
        build: 25,
    };

    #[test]
    fn reads_the_release_of_a_tag() {
        assert_eq!(release_of_tag("v1.0.0"), Some(([1, 0, 0], None)));
        assert_eq!(release_of_tag("v1.20.3"), Some(([1, 20, 3], None)));
        assert_eq!(release_of_tag("v0.1.0-4"), Some(([0, 1, 0], Some(4))));
        assert_eq!(release_of_tag("1.0.0"), None);
        assert_eq!(release_of_tag("v1.0"), None);
        assert_eq!(release_of_tag("v1.0.0.0"), None);
        assert_eq!(release_of_tag("v0.1.0-beta"), None);
        assert_eq!(release_of_tag("v-4"), None);
    }

    #[test]
    fn offers_a_newer_version() {
        assert_eq!(
            update_from(&release("v1.0.1"), ONE),
            Some(Update {
                tag: "v1.0.1".into(),
                version: "1.0.1".into(),
                build: None,
                archive: "https://example.com/v1.0.1.zip".into(),
                checksum: "https://example.com/v1.0.1.zip.sha256".into(),
                notes: "- Faster scrolling".into(),
            })
        );
        assert!(update_from(&release("v1.1.0"), ONE).is_some());
        assert!(update_from(&release("v2.0.0"), ONE).is_some());
    }

    #[test]
    fn lists_only_the_changes() {
        let update = |notes: &str| Update {
            notes: notes.into(),
            ..update_from(&release("v1.0.1"), ONE).unwrap()
        };
        assert_eq!(
            update(
                "- Release 1.0.1\n- Faster scrolling\r\n  * Release notes look better\n\n\
                 T-Shirt for Macs with Apple silicon, built from abc.\n\nOpen Anyway.",
            )
            .changes(),
            ["Faster scrolling", "Release notes look better"]
        );
        assert!(update("Nothing in a list").changes().is_empty());
        assert!(update("").changes().is_empty());
    }

    #[test]
    fn offers_the_first_version_to_the_numbered_builds_before_it() {
        assert!(update_from(&release("v1.0.0"), OLD).is_some());
    }

    #[test]
    fn still_compares_numbered_builds() {
        let update = update_from(&release("v0.1.0-19"), OLD).unwrap();
        assert_eq!((update.version.as_str(), update.build), ("0.1.0", Some(19)));
        assert_eq!(update_from(&release("v0.1.0-18"), OLD), None);
    }

    #[test]
    fn offers_nothing_to_the_same_or_a_newer_version() {
        assert_eq!(update_from(&release("v1.0.0"), ONE), None);
        assert_eq!(update_from(&release("v0.9.9"), ONE), None);
        assert_eq!(update_from(&release("v0.1.0-40"), ONE), None);
    }

    #[test]
    fn never_replaces_a_build_of_your_own() {
        let own = Running {
            version: "1.0.0",
            build: 0,
        };
        assert_eq!(update_from(&release("v2.0.0"), own), None);
    }

    #[test]
    fn offers_nothing_without_both_files() {
        let without_checksum = r#"{"tag_name": "v1.0.1", "assets": [
            {"name": "T-Shirt-v1.0.1-arm64.zip", "browser_download_url": "https://example.com/a.zip"}
        ]}"#;
        assert_eq!(update_from(without_checksum, ONE), None);
        assert_eq!(update_from(r#"{"tag_name": "v1.0.1"}"#, ONE), None);
    }

    #[test]
    fn offers_nothing_unfinished() {
        let draft = release("v1.0.1").replace(r#""draft": false"#, r#""draft": true"#);
        assert_eq!(update_from(&draft, ONE), None);
        let prerelease =
            release("v1.0.1").replace(r#""prerelease": false"#, r#""prerelease": true"#);
        assert_eq!(update_from(&prerelease, ONE), None);
    }

    #[test]
    fn ignores_answers_that_are_not_releases() {
        assert_eq!(update_from("", ONE), None);
        assert_eq!(
            update_from(r#"{"message": "API rate limit exceeded"}"#, ONE),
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
