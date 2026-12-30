/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */


//! Settings as separate items, so that two Macs only disagree when they change the same thing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Item;
use crate::settings::{MOST_TRANSPARENT, Settings};
use crate::theme::{CUSTOM_THEME, Colors, CustomTheme, DEFAULT_THEME, SavedTheme, free_name};

/// The settings that are one item each, by their names in [`Settings`].
const SETTINGS: &[&str] = &[
    "search_engine",
    "show_title_bar",
    "ad_blocker",
    "copy_selection",
    "show_bookmarks",
    "new_window_page",
    "show_visualizer",
];
/// The same for those that belong to the theme.
const LOOKS: &[&str] = &["transparency", "see_through_pages"];
/// The same for those that belong to the passwords.
const OFFERS: &[&str] = &["save_passwords"];
/// The kind of the items that are saved logins. They are only ever kept in the vault.
pub(crate) const LOGIN: &str = "login";
/// The settings that stay on each Mac.
#[cfg(test)]
const NOT_SYNCED: &[&str] = &[
    // This depends on how much memory the Mac has.
    "awake_pages",
    "welcomed",
    // The other Mac may not have been asked yet.
    "skipped_version",
];

/// What people can choose to sync.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    Settings,
    Themes,
    Shortcuts,
    Sites,
    Passwords,
    /// Pages, folders, projects and notes.
    Tees,
    Bookmarks,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Settings,
        Category::Themes,
        Category::Shortcuts,
        Category::Sites,
        Category::Passwords,
        Category::Tees,
        Category::Bookmarks,
    ];
}

/// What to sync on this Mac.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Choices {
    pub settings: bool,
    pub themes: bool,
    pub shortcuts: bool,
    pub sites: bool,
    /// Off until somebody turns it on, also for those who synced before this was possible.
    pub passwords: bool,
    /// Off for the same reason, as are the bookmarks.
    pub tees: bool,
    pub bookmarks: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            settings: true,
            themes: true,
            shortcuts: true,
            sites: true,
            passwords: false,
            tees: false,
            bookmarks: false,
        }
    }
}

impl Choices {
    pub fn has(&self, category: Category) -> bool {
        match category {
            Category::Settings => self.settings,
            Category::Themes => self.themes,
            Category::Shortcuts => self.shortcuts,
            Category::Sites => self.sites,
            Category::Passwords => self.passwords,
            Category::Tees => self.tees,
            Category::Bookmarks => self.bookmarks,
        }
    }

    pub fn set(&mut self, category: Category, is_on: bool) {
        match category {
            Category::Settings => self.settings = is_on,
            Category::Themes => self.themes = is_on,
            Category::Shortcuts => self.shortcuts = is_on,
            Category::Sites => self.sites = is_on,
            Category::Passwords => self.passwords = is_on,
            Category::Tees => self.tees = is_on,
            Category::Bookmarks => self.bookmarks = is_on,
        }
    }

    pub fn any(&self) -> bool {
        Category::ALL
            .into_iter()
            .any(|category| self.has(category))
    }
}

/// What an item belongs to, or nothing if this version does not know it.
pub fn category(item: &Item) -> Option<Category> {
    let id = item.id.as_str();
    match item.kind.as_str() {
        "setting" if SETTINGS.contains(&id) => Some(Category::Settings),
        "look" if LOOKS.contains(&id) || matches!(id, "chosen" | "custom") => {
            Some(Category::Themes)
        },
        "theme" => Some(Category::Themes),
        "shortcut" => Some(Category::Shortcuts),
        "link_site" | "ad_site" => Some(Category::Sites),
        "never_site" | LOGIN => Some(Category::Passwords),
        "offer" if id == "save_passwords" => Some(Category::Passwords),
        kind => super::tees::category_of(kind),
    }
}

/// Every item of the settings.
pub fn items(settings: &Settings) -> BTreeMap<Item, Value> {
    let mut items = BTreeMap::new();
    let fields = serde_json::to_value(settings).unwrap_or_default();
    for (kind, names) in [("setting", SETTINGS), ("look", LOOKS), ("offer", OFFERS)] {
        for name in names {
            items.insert(Item::new(kind, name), fields[name].clone());
        }
    }
    items.insert(Item::new("look", "custom"), json!(settings.custom_theme));
    let chosen = match settings.saved_theme(&settings.theme) {
        Some(theme) => json!({"saved": theme.id}),
        None if settings.theme == CUSTOM_THEME => json!("custom"),
        None => json!({"built_in": settings.theme}),
    };
    items.insert(Item::new("look", "chosen"), chosen);
    for theme in &settings.saved_themes {
        let colors = &theme.colors;
        let value = json!({
            "name": theme.name,
            "background": colors.background,
            "foreground": colors.foreground,
            "accent": colors.accent,
        });
        items.insert(Item::new("theme", &theme.id), value);
    }
    for (command, shortcut) in &settings.shortcuts {
        items.insert(Item::new("shortcut", command), json!(shortcut));
    }
    for (kind, sites) in [
        ("link_site", &settings.excluded_sites),
        ("ad_site", &settings.ad_blocker_off_sites),
        ("never_site", &settings.never_save_passwords),
    ] {
        for site in sites.iter().map(|site| site.trim()) {
            if !site.is_empty() {
                items.insert(Item::new(kind, site), json!(true));
            }
        }
    }
    items
}

/// Set everything of a category to what `all` says. Settings that it does not have stay, as do
/// those whose values make no sense, for example because a later version wrote them.
pub fn apply(settings: &mut Settings, all: &BTreeMap<Item, Value>, category: Category) {
    match category {
        Category::Settings => apply_fields(settings, all, "setting", SETTINGS),
        Category::Themes => {
            apply_fields(settings, all, "look", LOOKS);
            settings.transparency = settings.transparency.min(MOST_TRANSPARENT);
            apply_themes(settings, all);
        },
        Category::Shortcuts => {
            settings.shortcuts = of_kind(all, "shortcut")
                .filter_map(|(command, value)| {
                    Some((command.to_owned(), value.as_str()?.to_owned()))
                })
                .collect();
        },
        Category::Sites => {
            apply_sites(&mut settings.excluded_sites, all, "link_site");
            apply_sites(&mut settings.ad_blocker_off_sites, all, "ad_site");
        },
        // The logins themselves are no settings: see `super::logins`.
        Category::Passwords => {
            apply_fields(settings, all, "offer", OFFERS);
            apply_sites(&mut settings.never_save_passwords, all, "never_site");
        },
        // These are no settings either: see `super::tees`.
        Category::Tees | Category::Bookmarks => {},
    }
}

fn of_kind<'a>(
    all: &'a BTreeMap<Item, Value>,
    kind: &'a str,
) -> impl Iterator<Item = (&'a str, &'a Value)> {
    all.iter()
        .filter(move |(item, _)| item.kind == kind)
        .map(|(item, value)| (item.id.as_str(), value))
}

fn apply_fields(settings: &mut Settings, all: &BTreeMap<Item, Value>, kind: &str, names: &[&str]) {
    for name in names {
        let Some(value) = all.get(&Item::new(kind, name)) else {
            continue;
        };
        let mut fields = serde_json::to_value(&*settings).unwrap_or_default();
        fields[name] = value.clone();
        if let Ok(changed) = serde_json::from_value(fields) {
            *settings = changed;
        }
    }
}

/// Sites that are listed already keep their order, and new ones go to the end.
fn apply_sites(sites: &mut Vec<String>, all: &BTreeMap<Item, Value>, kind: &str) {
    sites.retain(|site| {
        let site = site.trim();
        site.is_empty() || all.contains_key(&Item::new(kind, site))
    });
    for (site, _) in of_kind(all, kind) {
        if !sites.iter().any(|other| other.trim() == site) {
            sites.push(site.to_owned());
        }
    }
}

/// The saved themes are made anew, in the order of their IDs, so that they and their names depend
/// only on the items and not on the order in which those arrived.
fn apply_themes(settings: &mut Settings, all: &BTreeMap<Item, Value>) {
    let custom = all
        .get(&Item::new("look", "custom"))
        .and_then(|value| serde_json::from_value::<CustomTheme>(value.clone()).ok())
        .filter(|custom| custom.colors().is_some() || *custom == CustomTheme::default());
    if let Some(custom) = custom {
        settings.custom_theme = custom;
    }
    let chosen_before = settings
        .saved_theme(&settings.theme)
        .map(|theme| theme.id.clone());
    let mut themes: Vec<SavedTheme> = Vec::new();
    for (id, value) in of_kind(all, "theme") {
        let Some(name) = value["name"].as_str() else {
            continue;
        };
        let Ok(colors) = serde_json::from_value::<CustomTheme>(value.clone()) else {
            continue;
        };
        if colors.colors().is_none() {
            continue;
        }
        let name = free_name(name, themes.iter().map(|theme| theme.name.as_str()));
        themes.push(SavedTheme {
            id: id.to_owned(),
            name,
            colors,
        });
    }
    let name_of = |id: &str| {
        themes
            .iter()
            .find(|theme| theme.id == id)
            .map_or(DEFAULT_THEME, |theme| theme.name.as_str())
            .to_owned()
    };
    let chosen = all
        .get(&Item::new("look", "chosen"))
        .and_then(|value| match (&value["built_in"], &value["saved"]) {
            (Value::String(name), _) if name == DEFAULT_THEME || Colors::named(name).is_some() => {
                Some(name.clone())
            },
            (_, Value::String(id)) => Some(name_of(id)),
            _ => (value == "custom").then(|| CUSTOM_THEME.to_owned()),
        })
        .or_else(|| chosen_before.as_deref().map(name_of));
    if let Some(chosen) = chosen {
        settings.theme = chosen;
    }
    settings.saved_themes = themes;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;
    use crate::theme::{CustomTheme, SavedTheme};

    const ALL: [Category; 7] = Category::ALL;

    fn colors(background: &str) -> CustomTheme {
        CustomTheme {
            background: background.to_owned(),
            foreground: "#FFFFFF".to_owned(),
            accent: "#00FF00".to_owned(),
        }
    }

    fn theme(id: &str, name: &str) -> SavedTheme {
        SavedTheme {
            id: id.to_owned(),
            name: name.to_owned(),
            colors: colors("#101010"),
        }
    }

    /// Settings that differ from the default ones in everything.
    fn changed() -> Settings {
        Settings {
            search_engine: "Google".to_owned(),
            excluded_sites: vec!["a.org".to_owned(), "b.org".to_owned()],
            awake_pages: 3,
            show_title_bar: true,
            shortcuts: [("NewNote".to_owned(), "main+u".to_owned())].into(),
            ad_blocker: false,
            ad_blocker_off_sites: vec!["c.org".to_owned()],
            save_passwords: false,
            never_save_passwords: vec!["d.org".to_owned()],
            theme: "Dusk".to_owned(),
            custom_theme: colors("#202020"),
            saved_themes: vec![theme("1", "Night"), theme("2", "Dusk")],
            transparency: 30,
            see_through_pages: false,
            copy_selection: false,
            show_bookmarks: false,
            new_window_page: "https://a.org/".to_owned(),
            show_visualizer: false,
            welcomed: true,
            skipped_version: "1.0.1".to_owned(),
        }
    }

    fn themes(entries: &[(&str, &str)]) -> BTreeMap<Item, Value> {
        let settings = Settings {
            saved_themes: entries.iter().map(|(id, name)| theme(id, name)).collect(),
            ..Default::default()
        };
        items(&settings)
    }

    fn names(settings: &Settings) -> Vec<(&str, &str)> {
        settings
            .saved_themes
            .iter()
            .map(|theme| (theme.id.as_str(), theme.name.as_str()))
            .collect()
    }

    #[test]
    fn goes_there_and_back() {
        let from = changed();
        let mut to = Settings::default();
        for category in ALL {
            apply(&mut to, &items(&from), category);
        }
        let unsynced = Settings::default();
        let expected = Settings {
            awake_pages: unsynced.awake_pages,
            welcomed: unsynced.welcomed,
            skipped_version: unsynced.skipped_version,
            ..from.clone()
        };
        assert_eq!(to, expected);
        // And back to the start, where most lists are empty.
        for category in ALL {
            apply(&mut to, &items(&Settings::default()), category);
        }
        // Only the order of new sites is not synced.
        let mut expected = Settings::default();
        expected.excluded_sites.sort();
        assert_eq!(to, expected);
    }

    #[test]
    fn leaves_other_categories_alone() {
        // The last two are no settings.
        for chosen in &ALL[..5] {
            let chosen = *chosen;
            let mut settings = Settings::default();
            apply(&mut settings, &items(&changed()), chosen);
            assert_ne!(settings, Settings::default());
            let before = items(&Settings::default());
            let after = items(&settings);
            let differ = before.iter().filter(|(item, value)| after.get(item) != Some(value));
            let added = after.iter().filter(|(item, _)| !before.contains_key(item));
            for (item, _) in differ.chain(added) {
                assert_eq!(category(item), Some(chosen));
            }
        }
    }

    #[test]
    fn knows_every_setting() {
        let Value::Object(fields) = serde_json::to_value(Settings::default()).unwrap() else {
            panic!()
        };
        let mut known: BTreeSet<&str> = [
            "excluded_sites",
            "ad_blocker_off_sites",
            "shortcuts",
            "theme",
            "custom_theme",
            "saved_themes",
            "never_save_passwords",
        ]
        .into();
        known.extend(SETTINGS);
        known.extend(LOOKS);
        known.extend(OFFERS);
        known.extend(NOT_SYNCED);
        // A new setting has to be added to one of the lists.
        assert_eq!(fields.keys().map(String::as_str).collect::<BTreeSet<_>>(), known);
    }

    #[test]
    fn settles_equal_names() {
        let mut settings = Settings::default();
        let both = themes(&[("2", "Night"), ("1", "Night")]);
        apply(&mut settings, &both, Category::Themes);
        assert_eq!(names(&settings), [("1", "Night"), ("2", "Night 2")]);
        apply(&mut settings, &both, Category::Themes);
        assert_eq!(names(&settings), [("1", "Night"), ("2", "Night 2")]);
        apply(&mut settings, &themes(&[("2", "Night")]), Category::Themes);
        assert_eq!(names(&settings), [("2", "Night")]);
        // A built-in name that a later version took.
        apply(&mut settings, &themes(&[("2", "Blake")]), Category::Themes);
        assert_eq!(names(&settings), [("2", "Blake 2")]);
    }

    #[test]
    fn follows_the_chosen_theme() {
        let mut settings = Settings::default();
        let mut all = themes(&[("1", "Night"), ("2", "Night")]);
        let chosen = Item::new("look", "chosen");
        all.insert(chosen.clone(), json!({"saved": "2"}));
        apply(&mut settings, &all, Category::Themes);
        assert_eq!(settings.theme, "Night 2");
        // Without a record of the choice, the same theme stays chosen under its new name.
        all.remove(&chosen);
        all.remove(&Item::new("theme", "1"));
        apply(&mut settings, &all, Category::Themes);
        assert_eq!(settings.theme, "Night");
        all.insert(chosen.clone(), json!({"built_in": "Blake"}));
        apply(&mut settings, &all, Category::Themes);
        assert_eq!(settings.theme, "Blake");
        all.insert(chosen, json!("custom"));
        apply(&mut settings, &all, Category::Themes);
        assert_eq!(settings.theme, "Custom");
    }

    #[test]
    fn uses_the_default_when_the_chosen_theme_is_gone() {
        let mut settings = Settings {
            theme: "Blake".to_owned(),
            ..Default::default()
        };
        let mut all = items(&settings);
        all.insert(Item::new("look", "chosen"), json!({"saved": "9"}));
        apply(&mut settings, &all, Category::Themes);
        assert_eq!(settings.theme, "Default");
    }

    #[test]
    fn ignores_bad_values() {
        let mut settings = changed();
        let mut all = items(&settings);
        for (kind, id, value) in [
            ("setting", "search_engine", json!(7)),
            ("setting", "awake_pages", json!(900)),
            ("setting", "nonsense", json!(true)),
            ("setting", "ad_blocker", json!("yes")),
            ("look", "custom", json!({"background": "red"})),
            ("look", "chosen", json!({"painted": "by hand"})),
            ("look", "see_through_pages", json!(null)),
            ("theme", "3", json!({"name": "Bad", "background": "red"})),
            ("theme", "4", json!({"name": 4, "background": "#101010"})),
            ("theme", "5", json!([])),
            ("shortcut", "NewProject", json!(1)),
        ] {
            all.insert(Item::new(kind, id), value);
        }
        for category in ALL {
            apply(&mut settings, &all, category);
        }
        assert_eq!(settings, changed());
        all.insert(Item::new("look", "transparency"), json!(200));
        apply(&mut settings, &all, Category::Themes);
        assert_eq!(settings.transparency, crate::settings::MOST_TRANSPARENT);
    }

    #[test]
    fn keeps_the_order_of_sites() {
        let mut settings = Settings {
            excluded_sites: ["z.org", "", "a.org", "m.org"].map(str::to_owned).to_vec(),
            ..Default::default()
        };
        let mut all = items(&settings);
        assert!(!all.contains_key(&Item::new("link_site", "")));
        all.remove(&Item::new("link_site", "a.org"));
        all.insert(Item::new("link_site", "b.org"), json!(true));
        apply(&mut settings, &all, Category::Sites);
        assert_eq!(settings.excluded_sites, ["z.org", "", "m.org", "b.org"]);
    }

    #[test]
    fn does_not_know_every_kind() {
        assert_eq!(category(&Item::new("future", "x")), None);
        assert_eq!(category(&Item::new("setting", "nonsense")), None);
        assert_eq!(category(&Item::new("theme", "x")), Some(Category::Themes));
        let choices = Choices {
            sites: false,
            ..Default::default()
        };
        assert!(choices.has(Category::Themes) && !choices.has(Category::Sites));
        assert!(choices.any() && Choices::default().sites);
        // Whoever synced before there were passwords did not agree to them.
        let before: Choices = serde_json::from_value(json!({"sites": true})).unwrap();
        assert!(!before.passwords && !Choices::default().passwords);
    }
}
