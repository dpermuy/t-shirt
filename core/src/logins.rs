/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved logins. The passwords themselves are kept by the system, such as the keychain on macOS;
//! this only knows which sites have which accounts, and reads what pages report about logins.

use serde::{Deserialize, Serialize};
use url::Url;

/// What a page logs to the console when somebody logs in on it, before the details as JSON. The
/// script that reports it is part of the app; a page could log it too, but the site of a login is
/// always the page's own, so the most it can do is offer its own details to be saved.
pub const REPORT_MARK: &str = "\u{1}T-Shirt login ";

/// What the script sends when somebody clicks a field of a login form on a page that has saved
/// logins, followed by where the field is, so that the logins can be suggested below it.
pub const FILL_MARK: &str = "\u{1}T-Shirt fill";

/// Where a login field is in the page's view, in the page's pixels from its top left corner.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct FieldPlace {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl FieldPlace {
    /// Read the place from what the script sent, if it asks for logins.
    pub fn from_message(message: &str) -> Option<FieldPlace> {
        let details = message.strip_prefix(FILL_MARK)?.strip_prefix(' ')?;
        let place: FieldPlace = serde_json::from_str(details).ok()?;
        [place.x, place.y, place.width, place.height]
            .iter()
            .all(|number| number.is_finite())
            .then_some(place)
    }
}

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

/// The address of a site from the parts of what WebKit calls its origin, if it has any.
pub fn site(scheme: &str, host: &str) -> Option<Url> {
    if host.is_empty() {
        return None;
    }
    // Addresses of version 6 need brackets.
    match host.contains(':') && !host.starts_with('[') {
        true => Url::parse(&format!("{scheme}://[{host}]/")),
        false => Url::parse(&format!("{scheme}://{host}/")),
    }
    .ok()
}

/// The host of a page, when passwords may be saved and filled in on it: only on secure pages,
/// which as in other browsers include those of this Mac.
pub fn host_for_passwords(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let is_local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    (url.scheme() == "https" || is_local).then_some(host)
}

/// The saved logins of a host, from all of them.
pub fn logins_for<'a>(logins: &'a [SavedLogin], host: &str) -> Vec<&'a SavedLogin> {
    let host = host.strip_prefix("www.").unwrap_or(host);
    logins
        .iter()
        .filter(|login| login.host.strip_prefix("www.").unwrap_or(&login.host) == host)
        .collect()
}

/// Passwords that are among the first that anyone tries, without digits and marks at their end.
const COMMON: &[&str] = &[
    "password",
    "passw0rd",
    "qwerty",
    "qwertyuiop",
    "asdfgh",
    "asdfghjkl",
    "letmein",
    "iloveyou",
    "admin",
    "welcome",
    "monkey",
    "dragon",
    "football",
    "baseball",
    "sunshine",
    "princess",
    "abc",
    "abcdef",
    "abcdefgh",
    "trustno",
    "master",
    "shadow",
    "superman",
    "secret",
    "login",
];

/// Whether a password is easy to guess: short, made of one kind of character, or common.
pub fn is_weak(password: &str) -> bool {
    let length = password.chars().count();
    if length < 8 {
        return true;
    }
    let mut first = password.chars();
    let first = first.next();
    if password.chars().all(|char| Some(char) == first) {
        return true;
    }
    let kinds = [
        password.chars().any(|char| char.is_lowercase()),
        password.chars().any(|char| char.is_uppercase()),
        password.chars().any(|char| char.is_ascii_digit()),
        password.chars().any(|char| !char.is_alphanumeric()),
    ];
    if kinds.iter().filter(|kind| **kind).count() == 1 && length < 12 {
        return true;
    }
    let base = password
        .to_lowercase()
        .trim_end_matches(|char: char| char.is_ascii_digit() || !char.is_alphanumeric())
        .to_owned();
    COMMON.contains(&base.as_str())
}

/// For every login with its password, whether the same password is saved for another site.
pub fn reused(logins: &[(&SavedLogin, &str)]) -> Vec<bool> {
    let site = |login: &SavedLogin| {
        login
            .host
            .strip_prefix("www.")
            .unwrap_or(&login.host)
            .to_owned()
    };
    logins
        .iter()
        .map(|(login, password)| {
            logins.iter().any(|(other, other_password)| {
                other_password == password && site(other) != site(login)
            })
        })
        .collect()
}

/// A login in a file exported by a password manager, with its password.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportedLogin {
    pub host: String,
    pub username: String,
    pub password: String,
}

/// The logins of websites in a CSV file exported by Passwords, Safari, Chrome or Firefox: the
/// rows with an address and a password, found by the names of the columns.
pub fn logins_in_csv(text: &str) -> Vec<ExportedLogin> {
    let mut rows = csv_rows(text).into_iter();
    let Some(header) = rows.next() else {
        return Vec::new();
    };
    let column = |name: &str| {
        header
            .iter()
            .position(|title| title.trim().eq_ignore_ascii_case(name))
    };
    let (Some(url), Some(username), Some(password)) =
        (column("url"), column("username"), column("password"))
    else {
        return Vec::new();
    };
    rows.filter_map(|row| {
        let field = |index: usize| row.get(index).map(String::as_str).unwrap_or_default();
        let address = field(url).trim();
        let parsed = url::Url::parse(address)
            .ok()
            .filter(|parsed| parsed.has_host())
            .or_else(|| url::Url::parse(&format!("https://{address}")).ok())?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let password = field(password);
        (!address.is_empty() && !password.is_empty()).then(|| ExportedLogin {
            host,
            username: field(username).trim().to_owned(),
            password: password.to_owned(),
        })
    })
    .collect()
}

/// The rows of a CSV file, with fields in quotes that may hold commas, quotes as `""` and lines.
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(char) = chars.next() {
        match (char, in_quotes) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            },
            ('"', _) => in_quotes = !in_quotes,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\r', false) if chars.peek() == Some(&'\n') => {},
            ('\n' | '\r', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            },
            (char, _) => field.push(char),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_belong_to_secure_sites() {
        let host = |scheme, host| site(scheme, host).as_ref().and_then(host_for_passwords);
        assert_eq!(host("https", "Bank.example").as_deref(), Some("bank.example"));
        assert_eq!(host("http", "bank.example"), None);
        assert_eq!(host("http", "localhost").as_deref(), Some("localhost"));
        assert_eq!(host("http", "::1").as_deref(), Some("[::1]"));
        assert_eq!(host("http", "[::1]").as_deref(), Some("[::1]"));
        // Pages without a site of their own.
        assert_eq!(host("", ""), None);
        assert_eq!(host("https", ""), None);
    }

    #[test]
    fn finds_weak_passwords() {
        for weak in [
            "",
            "abc",
            "1234567",
            "password",
            "Password1",
            "qwertyuiop",
            "aaaaaaaaaaaa",
            "12345678901",
        ] {
            assert!(is_weak(weak), "{weak:?} should be weak");
        }
        for strong in ["correct-horse-battery", "T7#kq9!vLm", "gH4kz-9Qw2-pL8x"] {
            assert!(!is_weak(strong), "{strong:?} should not be weak");
        }
    }

    #[test]
    fn finds_passwords_used_on_more_than_one_site() {
        let login = |host: &str| SavedLogin {
            host: host.to_owned(),
            username: "ada".to_owned(),
        };
        let logins = [
            (login("a.com"), "same"),
            (login("b.com"), "same"),
            (login("c.com"), "other"),
            (login("www.d.com"), "mine"),
            (login("d.com"), "mine"),
        ];
        let logins: Vec<(&SavedLogin, &str)> = logins.iter().map(|(l, p)| (l, *p)).collect();
        assert_eq!(reused(&logins), [true, true, false, false, false]);
    }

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
    fn reads_logins_exported_by_the_passwords_app() {
        let csv = "Title,URL,Username,Password,Notes,OTPAuth\r\n\
                   github.com (ada),https://github.com/login,ada,\"p,4\"\"ss\",,\r\n\
                   Wi-Fi,,,secret,,\r\n\
                   example,https://www.example.com/,bob,\"multi\nline\",\"a note\",\n";
        assert_eq!(
            logins_in_csv(csv),
            vec![
                ExportedLogin {
                    host: "github.com".into(),
                    username: "ada".into(),
                    password: "p,4\"ss".into(),
                },
                ExportedLogin {
                    host: "www.example.com".into(),
                    username: "bob".into(),
                    password: "multi\nline".into(),
                },
            ]
        );
    }

    #[test]
    fn reads_logins_exported_by_other_browsers() {
        let chrome = "name,url,username,password,note\nGitHub,https://github.com/,ada,pw,\n";
        let firefox = "\"url\",\"username\",\"password\",\"httpRealm\"\n\
                       \"https://github.com\",\"ada\",\"pw\",\"\"\n";
        for csv in [chrome, firefox] {
            assert_eq!(
                logins_in_csv(csv),
                vec![ExportedLogin {
                    host: "github.com".into(),
                    username: "ada".into(),
                    password: "pw".into(),
                }]
            );
        }
        assert!(logins_in_csv("not,a,password,file\n1,2,3,4").is_empty());
        assert!(logins_in_csv("").is_empty());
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

    #[test]
    fn reads_where_a_login_field_is() {
        let message = format!("{FILL_MARK} {{\"x\":10,\"y\":20.5,\"width\":300,\"height\":40}}");
        assert_eq!(
            FieldPlace::from_message(&message),
            Some(FieldPlace {
                x: 10.0,
                y: 20.5,
                width: 300.0,
                height: 40.0
            })
        );
        assert_eq!(FieldPlace::from_message(FILL_MARK), None);
        assert_eq!(FieldPlace::from_message("\u{1}T-Shirt login {}"), None);
        assert_eq!(
            FieldPlace::from_message(&format!("{FILL_MARK} {{\"x\":\"no\"}}")),
            None
        );
        let nowhere = format!("{FILL_MARK} {{\"x\":1e999,\"y\":0,\"width\":0,\"height\":0}}");
        assert_eq!(FieldPlace::from_message(&nowhere), None);
    }
}
