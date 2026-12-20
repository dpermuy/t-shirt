/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The ad blocker: which requests of a page to leave out, by filter lists such as EasyList.

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;

/// The filter lists the ad blocker uses: for ads, for trackers, and uBlock Origin's own, which
/// also undo what pages do when they notice an ad blocker, and fix what other lists break.
pub const FILTER_LISTS: &[(&str, &str)] = &[
    ("EasyList", "https://easylist.to/easylist/easylist.txt"),
    (
        "EasyPrivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "uBlock filters",
        "https://ublockorigin.github.io/uAssets/filters/filters.txt",
    ),
    (
        "uBlock quick fixes",
        "https://ublockorigin.github.io/uAssets/filters/quick-fixes.txt",
    ),
    (
        "uBlock unbreak",
        "https://ublockorigin.github.io/uAssets/filters/unbreak.txt",
    ),
];

/// The scripts that filter lists can have pages run, such as those that keep pages from noticing
/// the ad blocker, as Brave publishes them.
pub const SCRIPTLETS: (&str, &str) = (
    "Scriptlets",
    "https://raw.githubusercontent.com/brave/adblock-resources/master/dist/resources.json",
);

/// Decides which requests to block. Building one takes a moment, so it is made away from the user
/// interface and sent over when it is ready.
pub struct Blocker {
    engine: Engine,
    rules: usize,
}

impl Blocker {
    /// A blocker for the rules of filter lists in Adblock Plus syntax, with the scripts that
    /// they can have pages run, as JSON, if there are any.
    pub fn new(lists: &[String], scriptlets: Option<&str>) -> Self {
        let mut filters = FilterSet::new(false);
        let mut rules = 0;
        for list in lists {
            rules += list
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('!') && !line.starts_with('['))
                .count();
            filters.add_filter_list(list.clone(), ParseOptions::default());
        }
        let mut engine = Engine::new_with_filter_set(filters);
        let resources: Vec<adblock::resources::Resource> = scriptlets
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        engine.use_resources(resources);
        Self { engine, rules }
    }

    /// How many rules the lists have.
    pub fn rules(&self) -> usize {
        self.rules
    }

    /// Whether to block a request for `url`, made by the page at `page_url`. `kind` is what the
    /// request is for, as the Fetch standard calls it: "script", "image", "style", "font",
    /// "iframe", "video", "audio" or "" for fetch() and XMLHttpRequest.
    pub fn blocks(&self, url: &str, page_url: &str, kind: &str) -> bool {
        let request_type = match kind {
            "script" => "script",
            "image" => "image",
            "style" => "stylesheet",
            "font" => "font",
            "iframe" | "frame" => "sub_frame",
            "audio" | "video" | "track" => "media",
            "document" => "main_frame",
            "object" | "embed" => "object",
            "" => "xmlhttprequest",
            _ => "other",
        };
        match Request::new(url, page_url, request_type, "GET") {
            Ok(request) => {
                let result = self.engine.check_network_request(&request);
                result.should_block()
            },
            Err(_) => false,
        }
    }

    /// The script that the lists have the page at `page_url` run, or an empty one.
    pub fn page_script(&self, page_url: &str) -> String {
        self.engine.url_cosmetic_resources(page_url).injected_script
    }

    /// CSS selectors for the elements that hold ads on the page at `page_url`, to hide them.
    pub fn hidden_elements(&self, page_url: &str) -> Vec<String> {
        let resources = self.engine.url_cosmetic_resources(page_url);
        let mut selectors: Vec<String> = resources
            .hide_selectors
            .into_iter()
            .filter(|selector| !resources.exceptions.contains(selector))
            .collect();
        selectors.sort();
        selectors
    }
}

/// The rules of filter lists as WebKit content rule lists, in JSON, at most about `size` rules
/// each, since WebKit limits how big one list may be. Exceptions only act on the rules before
/// them in the same list, so every list ends with all of them.
pub fn content_rules(lists: &[String], size: usize) -> Vec<String> {
    use adblock::content_blocking::{CbRule, CbType};

    let mut filters = FilterSet::new(true);
    for list in lists {
        filters.add_filter_list(list.clone(), ParseOptions::default());
    }
    let Ok((rules, _)) = filters.into_content_blocking() else {
        return Vec::new();
    };
    let (exceptions, blocks): (Vec<CbRule>, Vec<CbRule>) = rules
        .into_iter()
        .partition(|rule| matches!(rule.action.typ, CbType::IgnorePreviousRules));
    blocks
        .chunks(size.max(1))
        .filter_map(|chunk| {
            let list: Vec<&CbRule> = chunk.iter().chain(&exceptions).collect();
            serde_json::to_string(&list).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocker() -> Blocker {
        Blocker::new(
            &[
                "! A comment\n||ads.example^\n/banner/*$image\n@@||ads.example/allowed.js\n\
               news.example##.sponsored\nnews.example##+js(say, hello)\n"
                    .to_owned(),
            ],
            // A scriptlet that logs its argument.
            Some(
                r#"[{"name": "say.js", "aliases": ["say"], "kind": {"mime": "application/javascript"},
                     "content": "Y29uc29sZS5sb2coJ3t7MX19Jyk7"}]"#,
            ),
        )
    }

    #[test]
    fn blocks_what_the_lists_say() {
        let blocker = blocker();
        let page = "https://news.example/story";
        assert!(blocker.blocks("https://ads.example/ad.js", page, "script"));
        assert!(blocker.blocks("https://cdn.example/banner/top.png", page, "image"));
        assert!(!blocker.blocks("https://cdn.example/banner/top.js", page, "script"));
        assert!(!blocker.blocks("https://ads.example/allowed.js", page, "script"));
        assert!(!blocker.blocks("https://news.example/app.js", page, "script"));
        assert!(!blocker.blocks("not an address", page, "script"));
        assert_eq!(blocker.rules(), 5);
    }

    #[test]
    fn runs_the_scripts_of_the_lists() {
        let blocker = blocker();
        assert!(
            blocker
                .page_script("https://news.example/")
                .contains("console.log('hello')")
        );
        assert!(blocker.page_script("https://other.example/").is_empty());
    }

    #[test]
    fn makes_content_rules_for_webkit() {
        let lists = [
            "||ads.example^\n||track.example^\n@@||ads.example/allowed.js\n\
                      news.example##.sponsored\n"
                .to_owned(),
        ];
        let chunks = content_rules(&lists, 2);
        assert!(chunks.len() >= 2, "{chunks:?}");
        for chunk in &chunks {
            let rules: Vec<serde_json::Value> = serde_json::from_str(chunk).unwrap();
            assert!(!rules.is_empty());
            // Exceptions only act on the rules before them in the same list, so every list
            // ends with all of them.
            assert_eq!(
                rules.last().unwrap()["action"]["type"],
                "ignore-previous-rules",
                "{chunk}"
            );
        }
        let all = chunks.concat();
        assert!(
            all.contains("ads\\\\.example") || all.contains("ads\\.example"),
            "{all}"
        );
        assert!(all.contains("css-display-none"));
        assert!(all.contains(".sponsored"));
    }

    #[test]
    fn hides_the_elements_of_ads() {
        let blocker = blocker();
        assert_eq!(
            blocker.hidden_elements("https://news.example/"),
            [".sponsored"]
        );
        assert!(blocker.hidden_elements("https://other.example/").is_empty());
    }
}
