/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The ad blocker, T-Shirt's first extension.
//!
//! It leaves out the requests of pages that EasyList, EasyPrivacy and uBlock Origin's lists name
//! as ads and trackers, hides the elements that held them, and runs the scripts the lists have
//! pages run. The lists are downloaded into the app's folder the first time and again once a
//! week. WebKit does the blocking and hiding, with content rule lists made from the lists by a
//! thread and compiled by WebKit, which keeps them until the lists change. Each page has rules
//! of its own, so that the blocker can be off on some sites.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use block2::RcBlock;
use linktree::blocker::{Blocker, FILTER_LISTS, SCRIPTLETS};
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKUserScript, WKUserScriptInjectionTime,
};
use url::Url;

use crate::app::App;
use crate::engine::WebView;
use crate::run_loop;

/// How old the lists may get before they are downloaded again.
const LIST_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How many rules go in one content rule list. WebKit refuses lists of more than 150,000.
const RULES_PER_LIST: usize = 50_000;

/// What the compiled lists of WebKit are called, followed by their number.
const IDENTIFIER: &str = "T-Shirt Ad Blocker ";

/// The rules for WebKit: either made just now, or the number of lists it compiled before.
enum Rules {
    Fresh(Vec<String>),
    Compiled(usize),
}

thread_local! {
    static BLOCKER: RefCell<Option<Rc<Blocker>>> = const { RefCell::new(None) };
    static RULE_LISTS: RefCell<Vec<Retained<WKContentRuleList>>> = const { RefCell::new(Vec::new()) };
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
                let key = lists_key(&folder);
                let rules = match compiled_count(&folder, &key) {
                    Some(count) => Rules::Compiled(count),
                    None => Rules::Fresh(linktree::blocker::content_rules(&lists, RULES_PER_LIST)),
                };
                (Blocker::new(&lists, scriptlets.as_deref()), rules, key)
            });
            PREPARING.store(false, Ordering::Release);
            run_loop::defer_from_any_thread(move |app| {
                let status = match result {
                    Ok((blocker, rules, key)) => {
                        load_rule_lists(app, folder.clone(), rules, key);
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

/// How the lists are turned into WebKit's rules. Change it when that changes, so that rules
/// compiled the old way are compiled again.
const RULES_VERSION: &str = "rules 2";

/// What tells the lists apart from those of another week, when each was downloaded, and rules
/// made from them another way.
fn lists_key(folder: &Path) -> String {
    let downloaded = FILTER_LISTS
        .iter()
        .map(|(name, _)| {
            std::fs::metadata(folder.join(format!("{name}.txt")))
                .and_then(|data| data.modified())
                .ok()
                .and_then(|modified| modified.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_secs())
                .to_string()
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("{RULES_VERSION} {downloaded}")
}

/// How many lists WebKit compiled from the lists that `key` names, if it did.
fn compiled_count(folder: &Path, key: &str) -> Option<usize> {
    let text = std::fs::read_to_string(folder.join("Compiled")).ok()?;
    let (count, compiled_key) = text.split_once('\n')?;
    (compiled_key.trim() == key).then(|| count.parse().ok())?
}

/// Have WebKit compile the rules, or find the lists it compiled before, and then give them to
/// every page.
fn load_rule_lists(app: &App, folder: PathBuf, rules: Rules, key: String) {
    // SAFETY: The default store is always there.
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(app.mtm) }) else {
        return;
    };
    let count = match &rules {
        Rules::Fresh(lists) => lists.len(),
        Rules::Compiled(count) => *count,
    };
    let lists: Rc<RefCell<Vec<Option<Retained<WKContentRuleList>>>>> =
        Rc::new(RefCell::new(vec![None; count]));
    let remaining = Rc::new(std::cell::Cell::new(count));
    let is_fresh = matches!(rules, Rules::Fresh(_));
    for index in 0..count {
        let lists = lists.clone();
        let remaining = remaining.clone();
        let folder = folder.clone();
        let key = key.clone();
        let handler = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            // SAFETY: WebKit gives a list or nothing.
            let list = unsafe { Retained::retain(list) };
            if list.is_none() && !error.is_null() {
                // SAFETY: The error is a valid one.
                let error = unsafe { &*error };
                log::warn!(
                    "WebKit could not use filter rules: {}",
                    error.localizedDescription()
                );
            }
            lists.borrow_mut()[index] = list;
            remaining.set(remaining.get() - 1);
            if remaining.get() > 0 {
                return;
            }
            let lists: Option<Vec<_>> = lists.borrow_mut().drain(..).collect();
            match lists {
                Some(lists) => {
                    if is_fresh {
                        let marker = format!("{count}\n{key}\n");
                        let _ = std::fs::write(folder.join("Compiled"), marker);
                    }
                    RULE_LISTS.with_borrow_mut(|cell| *cell = lists);
                    run_loop::defer(prepare_every_page);
                },
                None if !is_fresh => {
                    // WebKit lost what it compiled, so it compiles them again.
                    let _ = std::fs::remove_file(folder.join("Compiled"));
                    prepare(folder.clone(), false);
                },
                None => {},
            }
        });
        let identifier = NSString::from_str(&format!("{IDENTIFIER}{index}"));
        // SAFETY: The handler has the right signature.
        unsafe {
            match &rules {
                Rules::Fresh(json) => store
                    .compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                        Some(&identifier),
                        Some(&NSString::from_str(&json[index])),
                        Some(&handler),
                    ),
                Rules::Compiled(_) => store.lookUpContentRuleListForIdentifier_completionHandler(
                    Some(&identifier),
                    Some(&handler),
                ),
            }
        }
    }
}

fn prepare_every_page(app: &App) {
    for window in app.windows() {
        for page in window.pages() {
            if let Some(url) = page.webview.loading_url() {
                crate::delegate::prepare_page(app, &page.webview, &url);
            }
        }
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

/// Give a page the rules and scripts of the blocker for `url`, which it is about to load, or
/// take them away if the blocker is off there. See [`crate::delegate::prepare_page`].
pub fn prepare_page(app: &App, webview: &WebView, url: &Url) {
    let controller = webview.content_controller();
    let is_on = url
        .host_str()
        .is_some_and(|host| is_on_for(app, &host.to_ascii_lowercase()));
    // SAFETY: Taking the rules away is always fine.
    unsafe { controller.removeAllContentRuleLists() };
    if !is_on {
        return;
    }
    RULE_LISTS.with_borrow(|lists| {
        for list in lists {
            // SAFETY: The list is a valid one.
            unsafe { controller.addContentRuleList(list) };
        }
    });
    let script = BLOCKER.with_borrow(|blocker| {
        blocker
            .as_ref()
            .map(|blocker| blocker.page_script(url.as_str()))
    });
    if let Some(script) = script.filter(|script| !script.is_empty()) {
        // SAFETY: The source is a string.
        let script = unsafe {
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(app.mtm),
                &NSString::from_str(&script),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            )
        };
        // SAFETY: The script is a valid one.
        unsafe { controller.addUserScript(&script) };
    }
}
