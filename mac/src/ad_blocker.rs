/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The ad blocker, T-Shirt's first extension.
//!
//! It leaves out the requests of pages that EasyList and EasyPrivacy list as ads and trackers,
//! and hides the elements that held them. The lists are downloaded into the app's folder the first
//! time and again once a week. Building the blocker from them takes a moment, so a thread does
//! it and hands it to the main thread.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use linktree::blocker::{Blocker, FILTER_LISTS, SCRIPTLETS};
use servo::{WebResourceRequest, WebView};

use crate::app::App;
use crate::run_loop;

/// How old the lists may get before they are downloaded again.
const LIST_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

thread_local! {
    static BLOCKER: RefCell<Option<Rc<Blocker>>> = const { RefCell::new(None) };
    static STATUS: RefCell<String> = RefCell::new("Getting the filter lists ready…".to_owned());
}

/// Whether the lists are being read or downloaded.
static PREPARING: AtomicBool = AtomicBool::new(false);

fn folder(app: &App) -> PathBuf {
    app.data_directory.join("Filters")
}

/// Get the blocker ready, from the lists that were downloaded before if they are recent enough.
pub fn start(app: &App) {
    prepare(folder(app), false);
}

/// Download the lists again now.
pub fn update_lists(app: &App) {
    prepare(folder(app), true);
}

fn prepare(folder: PathBuf, force: bool) {
    if PREPARING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("AdBlocker".into())
        .spawn(move || {
            let result = read_lists(&folder, force).map(|mut lists| {
                // The last file is that of the scriptlets.
                let scriptlets = lists.pop();
                Blocker::new(&lists, scriptlets.as_deref())
            });
            PREPARING.store(false, Ordering::Release);
            run_loop::defer_from_any_thread(move |app| {
                let status = match result {
                    Ok(blocker) => {
                        let status = format!(
                            "{} rules, updated {}",
                            group_digits(blocker.rules()),
                            updated(&folder),
                        );
                        BLOCKER.with_borrow_mut(|cell| *cell = Some(Rc::new(blocker)));
                        status
                    },
                    Err(error) => {
                        log::warn!("The ad blocker is not ready: {error}");
                        format!("The filter lists could not be downloaded: {error}")
                    },
                };
                STATUS.with_borrow_mut(|cell| *cell = status);
                crate::settings::refresh_extensions(app);
            });
        });
    if spawned.is_err() {
        PREPARING.store(false, Ordering::Release);
    }
}

/// The text of every list, downloaded again when it is missing, old, or `force` says so.
fn read_lists(folder: &Path, force: bool) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let mut lists = Vec::new();
    for (name, url) in FILTER_LISTS.iter().chain([&SCRIPTLETS]) {
        let file = folder.join(format!("{name}.txt"));
        let age = std::fs::metadata(&file)
            .and_then(|data| data.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok());
        let is_fresh = age.is_some_and(|age| age < LIST_AGE);
        if force || !is_fresh {
            let downloaded = folder.join(format!("{name}.download"));
            match crate::updater::download_file(url, &downloaded) {
                Ok(()) => {
                    let _ = std::fs::rename(&downloaded, &file);
                },
                // An old list is better than none.
                Err(error) if file.exists() => log::warn!("Could not update {name}: {error}"),
                Err(error) => return Err(error),
            }
        }
        lists.push(std::fs::read_to_string(&file).map_err(|error| error.to_string())?);
    }
    Ok(lists)
}

/// When the lists were downloaded, such as "19 December 2026".
fn updated(folder: &Path) -> String {
    let modified = std::fs::metadata(folder.join(format!("{}.txt", FILTER_LISTS[0].0)))
        .and_then(|data| data.modified())
        .ok()
        .and_then(|modified| modified.duration_since(SystemTime::UNIX_EPOCH).ok());
    match modified {
        Some(since) => crate::updater::long_date_of_seconds(since.as_secs()),
        None => "never".to_owned(),
    }
}

fn group_digits(number: usize) -> String {
    let digits = number.to_string();
    let mut result = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

/// What the Extensions settings say about the lists.
pub fn status() -> String {
    STATUS.with_borrow(Clone::clone)
}

/// The host of the page that a WebView shows, if any.
pub fn host_of(webview: &WebView) -> Option<String> {
    webview
        .url()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
}

/// Whether the ad blocker acts on the pages of a host.
pub fn is_on_for(app: &App, host: &str) -> bool {
    app.library.borrow().settings().blocks_ads_on(host)
}

/// Whether to leave out a request that a page makes.
pub fn blocks(app: &App, webview: &WebView, request: &WebResourceRequest) -> bool {
    // The page itself always loads; what it brings with it may not.
    if request.is_for_main_frame {
        return false;
    }
    let Some(page_url) = webview.url() else {
        return false;
    };
    let Some(host) = page_url.host_str() else {
        return false;
    };
    if !is_on_for(app, &host.to_ascii_lowercase()) {
        return false;
    }
    BLOCKER.with_borrow(|blocker| {
        blocker.as_ref().is_some_and(|blocker| {
            blocker.blocks(
                request.url.as_str(),
                page_url.as_str(),
                request.destination.as_str(),
            )
        })
    })
}

/// What a blocked request gets instead: an empty file of the kind that the page asked for, and
/// for images a transparent pixel.
pub fn stand_in(kind: &str) -> (&'static str, &'static [u8]) {
    const PIXEL: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xff, 0xff, 0xff, 0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
    ];
    match kind {
        "script" => ("text/javascript", b""),
        "style" => ("text/css", b""),
        "image" => ("image/gif", PIXEL),
        "iframe" | "frame" => ("text/html", b""),
        _ => ("text/plain", b""),
    }
}

/// A script that hides the elements that held ads on a page, or nothing.
pub fn hiding_script(app: &App, webview: &WebView) -> Option<String> {
    let page_url = webview.url()?;
    if !is_on_for(app, &page_url.host_str()?.to_ascii_lowercase()) {
        return None;
    }
    let (selectors, page_script) = BLOCKER.with_borrow(|blocker| {
        blocker.as_ref().map(|blocker| {
            (
                blocker.hidden_elements(page_url.as_str()),
                blocker.page_script(page_url.as_str()),
            )
        })
    })?;
    if selectors.is_empty() && page_script.is_empty() {
        return None;
    }
    let mut script = page_script;
    if !selectors.is_empty() {
        let css = format!("{} {{ display: none !important; }}", selectors.join(",\n"));
        let css = serde_json::to_string(&css).ok()?;
        script.push_str(&format!(
            "\n;(() => {{ const style = document.createElement('style'); \
             style.textContent = {css}; \
             (document.head || document.documentElement).appendChild(style); }})();"
        ));
    }
    Some(script)
}
