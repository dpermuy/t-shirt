/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved logins. The passwords themselves are kept by the system, such as the keychain on macOS;
//! this only knows which sites have which accounts, and reads what pages report about logins.

use serde::{Deserialize, Serialize};

/// What a page logs to the console when somebody logs in on it, before the details as JSON. The
/// script that reports it is part of the app; a page could log it too, but the site of a login is
/// always the page's own, so the most it can do is offer its own details to be saved.
pub const REPORT_MARK: &str = "\u{1}T-Shirt login ";

/// An account on a site, without its password.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SavedLogin {
    pub host: String,
    pub username: String,
}

/// What a page reported about a login.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct LoginReport {
    #[serde(default)]
    pub username: String,
    pub password: String,
}

impl LoginReport {
    /// The login in a console message, if it is a report.
    pub fn from_console_message(message: &str) -> Option<Self> {
        let json = message.strip_prefix(REPORT_MARK)?;
        let report: LoginReport = serde_json::from_str(json).ok()?;
        let report = LoginReport {
            username: report.username.trim().to_owned(),
            password: report.password,
        };
        (!report.password.is_empty() &&
            report.password.len() < 1024 &&
            report.username.len() < 1024)
            .then_some(report)
    }
}

/// The saved logins of a host, from all of them.
pub fn logins_for<'a>(logins: &'a [SavedLogin], host: &str) -> Vec<&'a SavedLogin> {
    let host = host.strip_prefix("www.").unwrap_or(host);
    logins
        .iter()
        .filter(|login| login.host.strip_prefix("www.").unwrap_or(&login.host) == host)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reports_of_logins() {
        let message =
            format!(r#"{REPORT_MARK}{{"username": " ada@example.com ", "password": "p4ss"}}"#);
        assert_eq!(
            LoginReport::from_console_message(&message),
            Some(LoginReport {
                username: "ada@example.com".to_owned(),
                password: "p4ss".to_owned()
            })
        );
        let without_username = format!(r#"{REPORT_MARK}{{"password": "p4ss"}}"#);
        assert_eq!(
            LoginReport::from_console_message(&without_username).map(|report| report.username),
            Some(String::new())
        );
        for message in [
            "an ordinary message".to_owned(),
            format!(r#"{REPORT_MARK}{{"username": "ada", "password": ""}}"#),
            format!("{REPORT_MARK}not json"),
            format!(r#"{REPORT_MARK}{{"password": "{}"}}"#, "x".repeat(2000)),
        ] {
            assert_eq!(
                LoginReport::from_console_message(&message),
                None,
                "{message}"
            );
        }
    }

    #[test]
    fn finds_the_logins_of_a_site() {
        let logins = vec![
            SavedLogin {
                host: "github.com".into(),
                username: "ada".into(),
            },
            SavedLogin {
                host: "www.example.com".into(),
                username: "bob".into(),
            },
        ];
        assert_eq!(logins_for(&logins, "github.com").len(), 1);
        assert_eq!(logins_for(&logins, "www.github.com").len(), 1);
        assert_eq!(logins_for(&logins, "example.com")[0].username, "bob");
        assert!(logins_for(&logins, "gist.github.com").is_empty());
    }
}
