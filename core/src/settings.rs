/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What the user can change in the Settings window. Unknown and missing values are ignored, so
/// that settings survive moving between versions of the app.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Settings {
    /// The name of one of [`crate::SEARCH_ENGINES`].
    pub search_engine: String,
    /// Sites whose links open in the same row, such as `example.com` or `*.example.com`.
    pub excluded_sites: Vec<String>,
    /// How many pages that are not showing stay loaded.
    pub awake_pages: usize,
    pub show_title_bar: bool,
    /// Changes to the default shortcuts, by the name of the command. An empty shortcut means
    /// that the command has none.
    pub shortcuts: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        let excluded_sites = [
            "calendar.google.com",
            "discord.com",
            "docs.google.com",
            "mail.google.com",
            "instagram.com",
            "notion.so",
            "x.com",
        ];
        Self {
            search_engine: crate::SEARCH_ENGINES[0].name.to_owned(),
            excluded_sites: excluded_sites.map(str::to_owned).to_vec(),
            awake_pages: 8,
            show_title_bar: false,
            shortcuts: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Whether links on a host open in the same row. An entry covers its own host with or
    /// without `www.`, and one that starts with `*.` covers everything beneath it too.
    pub fn is_excluded(&self, host: &str) -> bool {
        let host = host.strip_prefix("www.").unwrap_or(host);
        self.excluded_sites.iter().any(|entry| {
            let entry = site_of(entry);
            match entry.strip_prefix("*.") {
                Some(domain) => {
                    host == domain ||
                        host.strip_suffix(domain)
                            .is_some_and(|rest| rest.ends_with('.'))
                },
                None => !entry.is_empty() && host == entry,
            }
        })
    }
}

/// The host of an exclusion, which may have been pasted as a full address.
fn site_of(entry: &str) -> String {
    let entry = entry.trim().to_ascii_lowercase();
    let entry = entry
        .split_once("://")
        .map_or(entry.as_str(), |(_, rest)| rest);
    let entry = entry.split(['/', '?', '#', ':']).next().unwrap_or_default();
    entry.strip_prefix("www.").unwrap_or(entry).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusions() {
        let settings = Settings {
            excluded_sites: vec![
                "https://www.Example.com/path".to_owned(),
                "*.google.com".to_owned(),
                " ".to_owned(),
            ],
            ..Default::default()
        };
        for host in [
            "example.com",
            "www.example.com",
            "google.com",
            "mail.google.com",
        ] {
            assert!(settings.is_excluded(host), "{host}");
        }
        for host in ["sub.example.com", "notgoogle.com", "", "com"] {
            assert!(!settings.is_excluded(host), "{host}");
        }
    }
}
