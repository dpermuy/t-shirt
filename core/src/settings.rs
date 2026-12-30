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
    /// Whether the ad blocker is on.
    pub ad_blocker: bool,
    /// Sites where the ad blocker is off, written like [`Settings::excluded_sites`].
    pub ad_blocker_off_sites: Vec<String>,
    /// Whether to offer to save passwords, and to fill them in.
    pub save_passwords: bool,
    /// Sites whose passwords are never saved.
    pub never_save_passwords: Vec<String>,
    /// The name of the theme of the browser's own parts: [`crate::theme::DEFAULT_THEME`],
    /// [`crate::theme::CUSTOM_THEME`], or one of [`crate::theme::THEMES`] or of
    /// [`Settings::saved_themes`].
    pub theme: String,
    /// The colors of [`crate::theme::CUSTOM_THEME`].
    pub custom_theme: crate::theme::CustomTheme,
    /// The custom themes that were given names, in the order they were made.
    pub saved_themes: Vec<crate::theme::SavedTheme>,
    /// How see-through the window is with a theme, in percent, up to [`MOST_TRANSPARENT`].
    pub transparency: u8,
    /// Whether notes, projects and the start page are see-through like the rest of the window.
    pub see_through_pages: bool,
    /// Whether text is copied as soon as it is selected.
    pub copy_selection: bool,
    /// Whether the folder of bookmarks is a row of the sidebar.
    pub show_bookmarks: bool,
    /// The address that new windows open, or nothing for the start page.
    pub new_window_page: String,
    /// Whether the player in the sidebar shows how loud what plays is.
    pub show_visualizer: bool,
    /// Whether the walkthrough of the first start was done or skipped.
    pub welcomed: bool,
    /// The version that the user chose not to be offered again, such as `1.0.1`, if any.
    pub skipped_version: String,
}

/// The most see-through that a window can be, in percent, so that its text stays readable.
pub const MOST_TRANSPARENT: u8 = 60;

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
            search_engine: crate::address::DEFAULT_SEARCH_ENGINE.to_owned(),
            excluded_sites: excluded_sites.map(str::to_owned).to_vec(),
            awake_pages: 8,
            show_title_bar: false,
            shortcuts: BTreeMap::new(),
            ad_blocker: true,
            ad_blocker_off_sites: Vec::new(),
            save_passwords: true,
            never_save_passwords: Vec::new(),
            theme: crate::theme::DEFAULT_THEME.to_owned(),
            custom_theme: crate::theme::CustomTheme::default(),
            saved_themes: Vec::new(),
            transparency: 0,
            see_through_pages: true,
            copy_selection: true,
            show_bookmarks: true,
            new_window_page: String::new(),
            show_visualizer: true,
            welcomed: false,
            skipped_version: String::new(),
        }
    }
}

impl Settings {
    /// How opaque the window is, from 0 to 1.
    pub fn opacity(&self) -> f64 {
        1.0 - f64::from(self.transparency.min(MOST_TRANSPARENT)) / 100.0
    }

    /// How opaque what is behind notes, projects and the start page is, from 0 to 1.
    pub fn page_opacity(&self) -> f64 {
        match self.see_through_pages {
            true => self.opacity(),
            false => 1.0,
        }
    }

    /// The colors of the chosen theme, or none for the system's.
    pub fn theme_colors(&self) -> Option<crate::theme::Colors> {
        match self.theme.as_str() {
            crate::theme::CUSTOM_THEME => self.custom_theme.colors(),
            name => crate::theme::Colors::named(name)
                .or_else(|| self.saved_theme(name)?.colors.colors()),
        }
    }

    pub fn saved_theme(&self, name: &str) -> Option<&crate::theme::SavedTheme> {
        self.saved_themes.iter().find(|theme| theme.name == name)
    }

    /// Save colors as a theme and choose it. The custom theme starts anew after that. Returns
    /// the name the theme got, which differs from the one asked for where that is taken.
    pub fn save_theme(&mut self, name: &str, colors: crate::theme::Colors, id: String) -> String {
        let taken = self.saved_themes.iter().map(|theme| theme.name.as_str());
        let name = crate::theme::free_name(name, taken);
        self.saved_themes.push(crate::theme::SavedTheme {
            id,
            name: name.clone(),
            colors: crate::theme::CustomTheme::new(colors),
        });
        self.custom_theme = crate::theme::CustomTheme::default();
        self.theme.clone_from(&name);
        name
    }

    /// Give a saved theme another name. Returns the name it has then.
    pub fn rename_theme(&mut self, name: &str, new_name: &str) -> String {
        let Some(index) = self.saved_themes.iter().position(|theme| theme.name == name) else {
            return name.to_owned();
        };
        if new_name.trim().is_empty() {
            return name.to_owned();
        }
        let others = self.saved_themes.iter().map(|theme| theme.name.as_str());
        let new_name = crate::theme::free_name(new_name, others.filter(|other| *other != name));
        self.saved_themes[index].name.clone_from(&new_name);
        if self.theme == name {
            self.theme.clone_from(&new_name);
        }
        new_name
    }

    /// Forget a saved theme. If it was chosen, the default one is.
    pub fn delete_theme(&mut self, name: &str) {
        self.saved_themes.retain(|theme| theme.name != name);
        if self.theme == name {
            self.theme = crate::theme::DEFAULT_THEME.to_owned();
        }
    }

    /// Whether links on a host open in the same row. An entry covers its own host with or
    /// without `www.`, and one that starts with `*.` covers everything beneath it too.
    pub fn is_excluded(&self, host: &str) -> bool {
        is_listed(&self.excluded_sites, host)
    }

    /// Whether the ad blocker blocks anything on pages of a host.
    pub fn blocks_ads_on(&self, host: &str) -> bool {
        self.ad_blocker && !is_listed(&self.ad_blocker_off_sites, host)
    }

    /// Whether to offer to save passwords on a host.
    pub fn offers_to_save_passwords_on(&self, host: &str) -> bool {
        self.save_passwords && !is_listed(&self.never_save_passwords, host)
    }

    /// Turn the ad blocker off or back on for a host. Turning it back on removes every entry that
    /// covers the host.
    pub fn set_blocks_ads_on(&mut self, host: &str, blocks: bool) {
        let host = host
            .strip_prefix("www.")
            .unwrap_or(host)
            .to_ascii_lowercase();
        match blocks {
            true => self
                .ad_blocker_off_sites
                .retain(|entry| !is_listed(std::slice::from_ref(entry), &host)),
            false if !is_listed(&self.ad_blocker_off_sites, &host) => {
                self.ad_blocker_off_sites.push(host)
            },
            false => {},
        }
    }
}

/// Whether a list of sites covers a host. An entry covers its own host with or without `www.`, and
/// one that starts with `*.` covers everything beneath it too.
fn is_listed(entries: &[String], host: &str) -> bool {
    let host = host.strip_prefix("www.").unwrap_or(host);
    entries.iter().any(|entry| {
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

/// The host of an exclusion, which may have been pasted as a full address.
fn site_of(entry: &str) -> String {
    let entry = entry.trim().to_ascii_lowercase();
    let entry = entry
        .split_once("://")
        .map_or(entry.as_str(), |(_, rest)| rest);
    let entry = entry.split(['/', '?', '#', ':']).next().unwrap_or_default();
    entry.strip_prefix("www.").unwrap_or(entry).to_owned()
}

/// What a list becomes when somebody who saw it as `before` made it `after`, while it may have
/// become `current` in some other way.
pub fn merge_list(current: &[String], before: &[String], after: Vec<String>) -> Vec<String> {
    if current == before {
        return after;
    }
    let is_kept = |entry: &&String| after.contains(entry) || !before.contains(entry);
    let mut merged: Vec<_> = current.iter().filter(is_kept).cloned().collect();
    for entry in after {
        if !before.contains(&entry) && !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_bookmarks_and_the_start_page_to_begin_with() {
        let settings = Settings::default();
        assert!(settings.show_bookmarks);
        assert_eq!(settings.new_window_page, "");
        let old: Settings = serde_json::from_str(r#"{"awake_pages": 3}"#).unwrap();
        assert!(old.show_bookmarks);
        assert!(settings.show_visualizer);
        assert!(old.show_visualizer);
        assert!(!settings.welcomed);
    }

    #[test]
    fn searches_with_duckduckgo_to_begin_with() {
        assert_eq!(Settings::default().search_engine, "DuckDuckGo");
        assert_eq!(crate::SearchEngine::named("Nonsense").name, "DuckDuckGo");
    }

    #[test]
    fn picks_the_colors_of_the_theme() {
        use crate::theme::{Colors, CustomTheme, Rgb};

        let mut settings = Settings::default();
        assert_eq!(settings.theme_colors(), None);
        settings.theme = "Academic".to_owned();
        assert_eq!(
            settings.theme_colors(),
            Some(Colors {
                background: Rgb(0x04, 0x00, 0xa6),
                foreground: Rgb(0xf5, 0xbe, 0x41),
                accent: Rgb(255, 255, 255),
            })
        );
        settings.theme = "No such theme".to_owned();
        assert_eq!(settings.theme_colors(), None);
        settings.theme = "Custom".to_owned();
        settings.custom_theme = CustomTheme {
            background: "#101010".to_owned(),
            foreground: "#eeeeee".to_owned(),
            accent: "#ff0000".to_owned(),
        };
        assert_eq!(
            settings.theme_colors().map(|colors| colors.accent),
            Some(Rgb(255, 0, 0))
        );
        // A custom theme that is not whole is no theme.
        settings.custom_theme.accent.clear();
        assert_eq!(settings.theme_colors(), None);
        // Settings from before themes have the default one.
        let old: Settings = serde_json::from_str(r#"{"awake_pages": 4}"#).unwrap();
        assert_eq!(old.theme, "Default");
        assert_eq!(old.theme_colors(), None);
    }

    #[test]
    fn saves_themes_by_name() {
        use crate::theme::{Colors, CustomTheme, Rgb};

        let colors = |red| Colors {
            background: Rgb(red, 0, 0),
            foreground: Rgb(255, 255, 255),
            accent: Rgb(0, 255, 0),
        };
        let mut settings = Settings {
            theme: "Custom".to_owned(),
            custom_theme: CustomTheme::new(colors(1)),
            ..Default::default()
        };
        assert_eq!(settings.save_theme("  Night \n shift ", colors(1), "1".to_owned()), "Night shift");
        assert_eq!(settings.theme, "Night shift");
        assert_eq!(settings.theme_colors(), Some(colors(1)));
        assert_eq!(settings.custom_theme, CustomTheme::default());
        // Every theme has a name of its own, also next to the built-in ones.
        assert_eq!(settings.save_theme("night SHIFT", colors(2), "2".to_owned()), "night SHIFT 2");
        assert_eq!(settings.save_theme("Academic", colors(3), "3".to_owned()), "Academic 2");
        assert_eq!(settings.save_theme("custom", colors(4), "4".to_owned()), "custom 2");
        assert_eq!(settings.save_theme(" ", colors(5), "5".to_owned()), "My Theme");
        assert_eq!(settings.save_theme(&"é".repeat(90), colors(6), "6".to_owned()), "é".repeat(40));
        // The chosen theme stays chosen under its new name, and keeps its own name.
        settings.theme = "Night shift".to_owned();
        assert_eq!(settings.rename_theme("Night shift", "Night Shift"), "Night Shift");
        assert_eq!(settings.theme_colors(), Some(colors(1)));
        assert_eq!(settings.rename_theme("Night Shift", "My theme"), "My theme 2");
        assert_eq!(settings.rename_theme("My theme 2", " "), "My theme 2");
        assert_eq!(settings.rename_theme("Nobody", "Somebody"), "Nobody");
        // They survive being written down.
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
        settings.delete_theme("Academic 2");
        assert_eq!(settings.theme, "My theme 2");
        settings.delete_theme("My theme 2");
        assert_eq!((settings.theme.as_str(), settings.theme_colors()), ("Default", None));
        assert_eq!(settings.saved_themes.len(), 4);
    }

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

    #[test]
    fn ad_blocker_can_be_turned_off_for_a_site() {
        let mut settings = Settings::default();
        assert!(settings.blocks_ads_on("news.example.com"));
        settings.set_blocks_ads_on("www.News.example.com", false);
        assert!(!settings.blocks_ads_on("news.example.com"));
        assert!(settings.blocks_ads_on("example.com"));
        settings.set_blocks_ads_on("news.example.com", false);
        assert_eq!(settings.ad_blocker_off_sites, ["news.example.com"]);
        settings
            .ad_blocker_off_sites
            .push("*.example.com".to_owned());
        settings.set_blocks_ads_on("news.example.com", true);
        assert!(settings.blocks_ads_on("news.example.com"));
        assert!(settings.ad_blocker_off_sites.is_empty());
        settings.ad_blocker = false;
        assert!(!settings.blocks_ads_on("news.example.com"));
    }

    #[test]
    fn windows_are_opaque_unless_told_otherwise() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!((settings.opacity(), settings.page_opacity()), (1.0, 1.0));
        settings.transparency = 25;
        assert_eq!((settings.opacity(), settings.page_opacity()), (0.75, 0.75));
        settings.see_through_pages = false;
        assert_eq!(settings.page_opacity(), 1.0);
        // Never so far that text cannot be read.
        settings.transparency = 100;
        assert_eq!(settings.opacity(), 0.4);
    }

    #[test]
    fn edits_of_a_list_leave_other_edits_alone() {
        let list = |sites: &str| sites.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let merged = |current, before, after| {
            merge_list(&list(current), &list(before), list(after)).join(" ")
        };
        assert_eq!(merged("a b", "a b", "a c b"), "a c b");
        assert_eq!(merged("b a", "b a", "a b"), "a b");
        assert_eq!(merged("a b new", "a b", "a c"), "a new c");
        assert_eq!(merged("a", "a b", "a b"), "a");
        assert_eq!(merged("a c", "a", "a c"), "a c");
    }
}
