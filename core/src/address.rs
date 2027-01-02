/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use url::{Host, Url};

/// A place to send text that is not an address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SearchEngine {
    pub name: &'static str,
    /// The address of the results, up to and including the name of the query parameter.
    prefix: &'static str,
}

/// The search engine that addresses are searched with until the user picks another.
pub const DEFAULT_SEARCH_ENGINE: &str = "DuckDuckGo";

pub const SEARCH_ENGINES: &[SearchEngine] = &[
    SearchEngine {
        name: "Google",
        prefix: "https://www.google.com/search?q=",
    },
    SearchEngine {
        name: "Bing",
        prefix: "https://www.bing.com/search?q=",
    },
    SearchEngine {
        name: "Brave",
        prefix: "https://search.brave.com/search?q=",
    },
    SearchEngine {
        name: "DuckDuckGo",
        prefix: "https://duckduckgo.com/?q=",
    },
    SearchEngine {
        name: "Kagi",
        prefix: "https://kagi.com/search?q=",
    },
    SearchEngine {
        name: "Startpage",
        prefix: "https://www.startpage.com/do/search?query=",
    },
];

impl SearchEngine {
    pub fn named(name: &str) -> Self {
        *SEARCH_ENGINES
            .iter()
            .find(|engine| engine.name == name)
            .or_else(|| {
                SEARCH_ENGINES
                    .iter()
                    .find(|engine| engine.name == DEFAULT_SEARCH_ENGINE)
            })
            .unwrap_or(&SEARCH_ENGINES[0])
    }

    pub fn search(&self, text: &str) -> Url {
        let query: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
        Url::parse(&format!("{}{query}", self.prefix)).expect("The prefixes are valid")
    }
}

/// The schemes that a person can type or import.
fn is_allowed(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "file" | "about" | "data")
}

/// Turn what was typed into an address field into an address, searching for anything that does
/// not look like one. Returns `None` if there is nothing to open, or if it would be unsafe.
pub fn parse_address(input: &str, engine: &SearchEngine) -> Option<Url> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if is_path(input) &&
        let Ok(url) = Url::from_file_path(input)
    {
        return Some(url);
    }
    if input.chars().any(char::is_whitespace) && !input.contains("://") {
        // No address has spaces, but `javascript:alert(1 + 1)` does.
        return match input.to_ascii_lowercase().starts_with("javascript:") {
            true => None,
            false => Some(engine.search(input)),
        };
    }
    if let Ok(url) = Url::parse(input) {
        if is_allowed(&url) {
            return Some(url);
        }
        if matches!(url.scheme(), "javascript" | "vbscript" | "blob") {
            return None;
        }
        // Anything else is something like `localhost:8080` or `define:word`.
    }
    match looks_like_host(input) {
        Some(url) => Some(url),
        None => Some(engine.search(input)),
    }
}

/// Whether this is the whole path of a file, as this system writes them.
fn is_path(input: &str) -> bool {
    match cfg!(windows) {
        true => matches!(
            input.as_bytes(),
            [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic()
        ),
        false => input.starts_with('/'),
    }
}

fn looks_like_host(input: &str) -> Option<Url> {
    let url = Url::parse(&format!("https://{input}")).ok()?;
    if !url.username().is_empty() {
        return None;
    }
    let is_local = match url.host()? {
        Host::Domain("localhost") => true,
        Host::Domain(domain) => {
            let (_, last) = domain.trim_end_matches('.').rsplit_once('.')?;
            let is_suffix = last.len() >= 2 && last.chars().any(char::is_alphabetic);
            if !is_suffix {
                return None;
            }
            domain.ends_with(".localhost") || domain.ends_with(".local")
        },
        // The parser turns numbers such as `42` into addresses, but people do not mean that.
        Host::Ipv4(address) => {
            if !input.starts_with(&address.to_string()) {
                return None;
            }
            address.is_private() || address.is_loopback()
        },
        Host::Ipv6(address) => address.is_loopback(),
    };
    match is_local {
        // Development servers rarely have certificates.
        true => Url::parse(&format!("http://{input}")).ok(),
        false => Some(url),
    }
}

/// Whether a plain `http` address should be tried over `https` first: one of a site on the
/// internet, named by its domain. Addresses of this Mac, of the local network, and numbers are
/// left as they are, since such devices rarely have certificates.
pub fn upgrades_to_https(url: &Url) -> bool {
    if url.scheme() != "http" {
        return false;
    }
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.');
            domain.contains('.') &&
                !domain.ends_with(".local") &&
                !domain.ends_with(".localhost") &&
                !domain.ends_with(".internal") &&
                !domain.ends_with(".lan") &&
                !domain.ends_with(".home.arpa")
        },
        _ => false,
    }
}

/// If an address is the result page of a known search engine, what was searched for.
pub fn searched_text(url: &str) -> Option<String> {
    let engine = SEARCH_ENGINES.iter().find(|engine| {
        let path = engine.prefix.split('?').next().unwrap_or_default();
        url.strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('?'))
    })?;
    let key = engine.prefix.split_once('?')?.1.trim_end_matches('=');
    let url = Url::parse(url).ok()?;
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .filter(|text| !text.is_empty())
}

/// How an address reads without its scheme and `www.`, as completions show it.
fn bare(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

/// The site of an address, short: its host without `www.`, such as `github.com` for
/// `https://www.github.com/servo`. Addresses without a host, such as `about:blank`, are shown
/// whole.
pub fn site(url: &str) -> String {
    match Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
    {
        Some(host) => host.strip_prefix("www.").unwrap_or(&host).to_owned(),
        None => url.to_owned(),
    }
}

/// What to complete typed text to, from addresses visited or kept before: the site visited most
/// that starts with it, or once a `/` is typed, the whole address. Returns the typed text with the
/// rest added, keeping how it was typed.
pub fn complete_address(typed: &str, urls: &[&str]) -> Option<String> {
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    let wants_path = typed.contains('/');
    let lowered = typed.to_lowercase();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for url in urls {
        let bare = bare(url).trim_end_matches('/');
        let candidate = match wants_path {
            true => bare,
            false => bare.split(['/', '?', '#']).next().unwrap_or_default(),
        };
        if candidate.len() > typed.len() && candidate.to_lowercase().starts_with(&lowered) {
            *counts.entry(candidate.to_owned()).or_default() += 1;
        }
    }
    let best = counts
        .into_iter()
        .max_by(|(a, a_count), (b, b_count)| a_count.cmp(b_count).then(b.len().cmp(&a.len())))?
        .0;
    // The rest has to start where the typed text ends, also when it is not ASCII.
    let rest = best.get(typed.len()..)?;
    Some(format!("{typed}{rest}"))
}

/// A page to offer while an address is typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub url: String,
    pub title: String,
}

/// The pages that best fit typed text, best first: every word of it has to be in the title or the
/// address. Addresses that start with the text come first, then those visited most, then those
/// visited last. `pages` holds addresses with titles, newest first; it may hold one several times.
pub fn suggest(typed: &str, pages: &[(String, String)], limit: usize) -> Vec<Suggestion> {
    let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let lowered = typed.trim().to_lowercase();
    // For each address: how often it is there, where it first is, and its title.
    let mut found: std::collections::HashMap<&str, (usize, usize, &str)> = Default::default();
    for (index, (url, title)) in pages.iter().enumerate() {
        let haystack = format!("{} {}", bare(url), title).to_lowercase();
        if !words.iter().all(|word| haystack.contains(word.as_str())) {
            continue;
        }
        let entry = found
            .entry(url.as_str())
            .or_insert((0, index, title.as_str()));
        entry.0 += 1;
        if entry.2.is_empty() {
            entry.2 = title.as_str();
        }
    }
    let mut ranked: Vec<_> = found.into_iter().collect();
    ranked.sort_by(
        |(a_url, (a_count, a_index, _)), (b_url, (b_count, b_index, _))| {
            let a_starts = bare(a_url).to_lowercase().starts_with(&lowered);
            let b_starts = bare(b_url).to_lowercase().starts_with(&lowered);
            b_starts
                .cmp(&a_starts)
                .then(b_count.cmp(a_count))
                .then(a_index.cmp(b_index))
        },
    );
    ranked
        .into_iter()
        .take(limit)
        .map(|(url, (_, _, title))| Suggestion {
            url: url.to_owned(),
            title: title.to_owned(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_public_sites_to_https() {
        let upgrades = |url: &str| upgrades_to_https(&Url::parse(url).unwrap());
        assert!(upgrades("http://example.com/x?y"));
        assert!(upgrades("http://www.neverssl.com/"));
        assert!(!upgrades("https://example.com/"));
        assert!(!upgrades("http://localhost:8080/"));
        assert!(!upgrades("http://printer.local/"));
        assert!(!upgrades("http://app.localhost/"));
        assert!(!upgrades("http://192.168.1.1/"));
        assert!(!upgrades("http://8.8.8.8/"));
        assert!(!upgrades("http://[::1]/"));
        assert!(!upgrades("http://router/"));
        assert!(!upgrades("file:///tmp/x.html"));
    }

    fn parse(input: &str) -> Option<String> {
        parse_address(input, &SEARCH_ENGINES[0]).map(String::from)
    }

    #[test]
    fn addresses() {
        for (input, expected) in [
            ("https://example.com/a b", "https://example.com/a%20b"),
            (" example.com ", "https://example.com/"),
            ("example.com/path?q=1#x", "https://example.com/path?q=1#x"),
            ("localhost:8080/x", "http://localhost:8080/x"),
            ("127.0.0.1:3000", "http://127.0.0.1:3000/"),
            ("192.168.1.1", "http://192.168.1.1/"),
            ("8.8.8.8", "https://8.8.8.8/"),
            ("münchen.de", "https://xn--mnchen-3ya.de/"),
            ("about:blank", "about:blank"),
        ] {
            assert_eq!(parse(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn opens_files() {
        #[cfg(not(windows))]
        let files = [("/tmp/a.html", "file:///tmp/a.html")];
        #[cfg(windows)]
        let files = [
            (r"C:\pages\a b.html", "file:///C:/pages/a%20b.html"),
            ("C:/pages/a.html", "file:///C:/pages/a.html"),
            (r"c:\a.html", "file:///C:/a.html"),
        ];
        for (input, expected) in files {
            assert_eq!(parse(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn searches() {
        for (input, expected) in [
            ("new wave cinema", "new+wave+cinema"),
            ("rust", "rust"),
            ("42", "42"),
            ("3.14", "3.14"),
            ("what is example.com", "what+is+example.com"),
            ("me@example.com", "me%40example.com"),
            ("a&b=c", "a%26b%3Dc"),
            ("define:word", "define%3Aword"),
        ] {
            let expected = format!("https://www.google.com/search?q={expected}");
            assert_eq!(parse(input), Some(expected), "{input}");
        }
    }

    #[test]
    fn refused() {
        for input in [
            "",
            "  ",
            "javascript:alert(1)",
            "JavaScript:alert(1 + 1)",
            "vbscript:x",
        ] {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn search_text_is_recovered() {
        for engine in SEARCH_ENGINES {
            let url = engine.search("new wave & more");
            assert_eq!(
                searched_text(url.as_str()).as_deref(),
                Some("new wave & more")
            );
        }
        assert_eq!(searched_text("https://example.com/search?q=a"), None);
        assert_eq!(searched_text("https://www.google.com/search"), None);
    }

    #[test]
    fn completes_addresses() {
        let urls = [
            "https://github.com/servo/servo",
            "https://github.com/",
            "https://www.github.com/dpermuy",
            "https://gist.github.com/x",
            "https://www.google.com/search?q=a",
        ];
        assert_eq!(
            complete_address("git", &urls).as_deref(),
            Some("github.com")
        );
        assert_eq!(
            complete_address("GitH", &urls).as_deref(),
            Some("GitHub.com")
        );
        assert_eq!(complete_address("go", &urls).as_deref(), Some("google.com"));
        assert_eq!(
            complete_address("github.com/s", &urls).as_deref(),
            Some("github.com/servo/servo")
        );
        assert_eq!(complete_address("github.com", &urls), None);
        assert_eq!(complete_address("nothing", &urls), None);
        assert_eq!(complete_address("two words", &urls), None);
        assert_eq!(complete_address("", &urls), None);
    }

    #[test]
    fn suggests_pages() {
        let page = |url: &str, title: &str| (url.to_owned(), title.to_owned());
        let pages = [
            page("https://news.example/rust", "Rust news"),
            page("https://github.com/servo/servo", "Servo on GitHub"),
            page("https://github.com/servo/servo", "Servo on GitHub"),
            page("https://www.rust-lang.org/", "Rust Programming Language"),
            page("https://github.com/rust-lang/rust", ""),
        ];
        let urls = |typed: &str| -> Vec<String> {
            suggest(typed, &pages, 3)
                .into_iter()
                .map(|suggestion| suggestion.url)
                .collect()
        };
        // Starting with the text wins, then visits, then how recent.
        assert_eq!(
            urls("rust"),
            [
                "https://www.rust-lang.org/",
                "https://news.example/rust",
                "https://github.com/rust-lang/rust"
            ]
        );
        assert_eq!(
            urls("github"),
            [
                "https://github.com/servo/servo",
                "https://github.com/rust-lang/rust"
            ]
        );
        // Every word has to be there, in the title or the address.
        assert_eq!(urls("servo github"), ["https://github.com/servo/servo"]);
        assert!(urls("nothing here").is_empty());
        assert!(urls("  ").is_empty());
        assert_eq!(suggest("servo", &pages, 3)[0].title, "Servo on GitHub");
    }

    #[test]
    fn shortens_addresses_to_their_site() {
        assert_eq!(site("https://github.com/servo/servo"), "github.com");
        assert_eq!(site("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(site("http://mail.google.com:8080/"), "mail.google.com");
        assert_eq!(site("about:blank"), "about:blank");
        assert_eq!(site(""), "");
        assert_eq!(site("not an address"), "not an address");
    }
}
