/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What pages say about what they play, for the player in the sidebar.

use serde::Deserialize;

/// Whether a page plays something that can be heard.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    None,
    Playing,
    Paused,
}

/// What a page reported about what it plays.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default)]
pub struct Report {
    pub state: State,
    /// The title of what plays, as the page names it, else the page's own title.
    pub title: String,
    /// Who made it, if the page says.
    pub artist: String,
    #[serde(rename = "previous")]
    pub can_go_previous: bool,
    #[serde(rename = "next")]
    pub can_go_next: bool,
}

/// The longest title or artist kept.
const LONGEST: usize = 300;

impl Report {
    /// The report in a message of the page's script: JSON, or a state alone as older scripts
    /// send it. Anything else is a page that plays nothing.
    pub fn parse(message: &str) -> Report {
        let report = match message.trim() {
            "playing" => Report {
                state: State::Playing,
                ..Report::default()
            },
            "paused" => Report {
                state: State::Paused,
                ..Report::default()
            },
            message => serde_json::from_str(message).unwrap_or_default(),
        };
        let short = |text: &str| text.trim().chars().take(LONGEST).collect::<String>();
        Report {
            title: short(&report.title),
            artist: short(&report.artist),
            ..report
        }
    }
}

/// The loudness of each band, from 0 to 1, in what a page's analyser reported: numbers
/// separated by commas.
pub fn levels(text: &str) -> Vec<f64> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    text.split(',')
        .map(|part| part.trim().parse::<f64>().unwrap_or(0.0).clamp(0.0, 1.0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_a_page_plays() {
        let report = Report::parse(
            r#"{"state": "playing", "title": " Song ", "artist": "Band", "previous": false, "next": true}"#,
        );
        assert_eq!(
            report,
            Report {
                state: State::Playing,
                title: "Song".into(),
                artist: "Band".into(),
                can_go_previous: false,
                can_go_next: true,
            }
        );
    }

    #[test]
    fn reads_the_plain_states_of_older_scripts() {
        assert_eq!(Report::parse("paused").state, State::Paused);
        assert_eq!(Report::parse("none").state, State::None);
        assert_eq!(Report::parse("{nonsense").state, State::None);
    }

    #[test]
    fn keeps_titles_short() {
        let long = format!(r#"{{"state": "playing", "title": "{}"}}"#, "a".repeat(5000));
        assert_eq!(Report::parse(&long).title.chars().count(), 300);
    }

    #[test]
    fn reads_levels() {
        assert_eq!(levels("0,0.5,1,2,-1,x"), vec![0.0, 0.5, 1.0, 1.0, 0.0, 0.0]);
        assert!(levels("").is_empty());
    }
}
