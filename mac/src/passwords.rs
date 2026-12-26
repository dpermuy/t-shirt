/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved passwords, kept in the keychain like Safari's.
//!
//! A script in every page reports logins to the app (see `passwords.js`), and the app offers
//! to save them. The library keeps which sites have which accounts, so that suggesting them
//! needs no password. The passwords are sealed together in the library (see `linktree::vault`),
//! and only their key is in the keychain, which asks for it at most once after each update.

use std::cell::Cell;
use std::rc::Rc;

use linktree::logins::{ExportedLogin, FieldPlace, LoginReport, SavedLogin, logins_for};
use linktree::vault::{self, KEY_LENGTH, StoredLogin};
use security_framework::passwords::{get_generic_password, set_generic_password};
use security_framework::random::SecRandom;
use security_framework_sys::base::errSecItemNotFound;

use crate::app::App;
use crate::keychain_items::{self, Kept, Refusal};
use crate::page::Page;
use crate::ui;
use crate::window::BrowserWindow;

/// The script that reports logins and fills them in, which every page gets.
pub const SCRIPT: &str = include_str!("passwords.js");

const KEY: &str = "logins";
const VAULT: &str = "password vault";
/// The keychain item of the vault's key, under the library's folder, so that tests that keep
/// a library of their own never use the real one.
const KEY_SERVICE: &str = "T-Shirt saved passwords";

thread_local! {
    static VAULT_KEY: Cell<Option<[u8; KEY_LENGTH]>> = const { Cell::new(None) };
}

/// List a login as saved, as versions up to 1.3 did beside its keychain item.
#[cfg(feature = "automation")]
pub fn list_for_test(app: &App, host: &str, username: &str) {
    let mut logins = saved(app);
    logins.push(SavedLogin {
        host: host.to_owned(),
        username: username.to_owned(),
    });
    set_saved(app, logins);
}

/// Every saved login, without passwords.
pub fn saved(app: &App) -> Vec<SavedLogin> {
    app.with_store(|store| store.value::<Vec<SavedLogin>>(KEY))
        .unwrap_or_default()
}

fn set_saved(app: &App, mut logins: Vec<SavedLogin>) {
    logins.sort();
    logins.dedup();
    app.with_store(|store| store.set_value(KEY, &logins));
}

/// The key of the vault, from the keychain, made the first time there is something to seal.
fn vault_key(app: &App, may_make: bool) -> Result<[u8; KEY_LENGTH], String> {
    if let Some(key) = VAULT_KEY.get() {
        return Ok(key);
    }
    let account = app.data_directory.to_string_lossy();
    let key = match get_generic_password(KEY_SERVICE, &account) {
        Ok(bytes) => <[u8; KEY_LENGTH]>::try_from(bytes.as_slice()).map_err(|_| {
            "The key of your saved passwords in the keychain is damaged.".to_owned()
        })?,
        Err(error) if error.code() == errSecItemNotFound && may_make => {
            let key = random()?;
            set_generic_password(KEY_SERVICE, &account, &key).map_err(|error| error.to_string())?;
            key
        },
        Err(error) if error.code() == errSecItemNotFound => {
            return Err("The key of your saved passwords is missing from the keychain.".to_owned());
        },
        Err(error) => return Err(error.to_string()),
    };
    VAULT_KEY.set(Some(key));
    Ok(key)
}

fn random<const LENGTH: usize>() -> Result<[u8; LENGTH], String> {
    let mut bytes = [0; LENGTH];
    SecRandom::default()
        .copy_bytes(&mut bytes)
        .map_err(|_| "macOS could not make a random key.".to_owned())?;
    Ok(bytes)
}

/// Every login in the vault, with its password.
fn stored(app: &App) -> Result<Vec<StoredLogin>, String> {
    let sealed: Option<String> = app
        .library
        .borrow()
        .store()
        .value(VAULT)
        .map_err(|error| error.to_string())?;
    match sealed {
        None => Ok(Vec::new()),
        Some(sealed) => vault::open(&vault_key(app, false)?, &sealed).map_err(|e| e.to_string()),
    }
}

fn set_stored(app: &App, logins: &[StoredLogin]) -> Result<(), String> {
    let sealed = vault::seal(&vault_key(app, true)?, &random()?, logins);
    app.library
        .borrow()
        .store()
        .set_value(VAULT, &sealed)
        .map_err(|error| error.to_string())
}

/// The password of a saved login. One that an earlier version kept in the keychain is moved
/// into the vault; without `may_ask`, only if the keychain lets this build read it at once.
fn password(app: &App, login: &SavedLogin, may_ask: bool) -> Option<String> {
    match stored(app) {
        Ok(logins) => {
            if let Some(password) = vault::password_of(&logins, &login.host, &login.username) {
                return Some(password.to_owned());
            }
        },
        Err(error) => {
            log::warn!("Could not read the saved passwords: {error}");
            return None;
        },
    }
    match keychain_items::read(None, &login.host, &login.username, may_ask) {
        Kept::Found(password) => {
            let found = StoredLogin {
                host: login.host.clone(),
                username: login.username.clone(),
                password: password.clone(),
            };
            if let Err(error) = move_into_vault(app, vec![found]) {
                log::warn!("Could not move a password out of the keychain: {error}");
            }
            Some(password)
        },
        Kept::Locked | Kept::Missing => None,
    }
}

/// Keep passwords that were in the keychain in the vault, and only then take them out of it.
fn move_into_vault(app: &App, found: Vec<StoredLogin>) -> Result<(), String> {
    let mut logins = stored(app)?;
    for login in &found {
        if vault::password_of(&logins, &login.host, &login.username).is_none() {
            vault::put(&mut logins, login.clone());
        }
    }
    set_stored(app, &logins)?;
    for login in found {
        keychain_items::delete(None, &login.host, &login.username);
    }
    Ok(())
}

/// Move every password an earlier version kept in the keychain that this build may read into
/// the vault. Returns the saved logins whose passwords the keychain keeps from this build.
pub fn move_from_keychain(app: &App) -> Result<Vec<SavedLogin>, String> {
    let logins = stored(app)?;
    let mut found = Vec::new();
    let mut locked = Vec::new();
    for login in saved(app) {
        if vault::password_of(&logins, &login.host, &login.username).is_some() {
            continue;
        }
        match keychain_items::read(None, &login.host, &login.username, false) {
            Kept::Found(password) => found.push(StoredLogin {
                host: login.host,
                username: login.username,
                password,
            }),
            Kept::Locked => locked.push(login),
            Kept::Missing => {},
        }
    }
    if !found.is_empty() {
        move_into_vault(app, found)?;
    }
    Ok(locked)
}

/// Let this build read the passwords the keychain keeps from it, with the keychain's password,
/// and move them into the vault. Slow, so away from the main thread; `done` gets how many are
/// still locked, or what went wrong.
pub fn unlock_keychain(
    locked: Vec<SavedLogin>,
    keychain_password: String,
    done: impl FnOnce(&App, Result<usize, String>) + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut found = Vec::new();
        let mut result = Ok(());
        for login in &locked {
            match keychain_items::allow_this_build(
                None,
                &login.host,
                &login.username,
                &keychain_password,
            ) {
                Ok(()) => {},
                // Wrong for one, wrong for all.
                Err(Refusal::WrongPassword) => {
                    result = Err("That is not the password of your login keychain.".to_owned());
                    break;
                },
                Err(Refusal::Other(error)) => {
                    log::warn!("Could not unlock a password in the keychain: {error}");
                    continue;
                },
            }
            if let Kept::Found(password) =
                keychain_items::read(None, &login.host, &login.username, false)
            {
                found.push(StoredLogin {
                    host: login.host.clone(),
                    username: login.username.clone(),
                    password,
                });
            }
        }
        drop(keychain_password);
        crate::run_loop::defer_from_any_thread(move |app| {
            let result = result.and_then(|()| {
                if !found.is_empty() {
                    move_into_vault(app, found)?;
                }
                Ok(move_from_keychain(app)?.len())
            });
            done(app, result);
        });
    });
}

/// The host of a page, when passwords may be saved and filled in on it: only on secure pages,
/// which as in other browsers include those of this Mac.
fn host_for_passwords(page: &Page) -> Option<String> {
    let url = page.webview.url()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let is_local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    (url.scheme() == "https" || is_local).then_some(host)
}

/// A page reported a login: offer to save it, unless it is saved already.
pub fn offer_to_save(app: &App, window: &Rc<BrowserWindow>, page: &Page, report: LoginReport) {
    if window.is_private {
        return;
    }
    let Some(host) = host_for_passwords(page) else {
        return;
    };
    if !app
        .library
        .borrow()
        .settings()
        .offers_to_save_passwords_on(&host)
    {
        return;
    }
    let logins = saved(app);
    let existing = logins_for(&logins, &host)
        .into_iter()
        .find(|login| login.username == report.username)
        .cloned();
    if let Some(login) = &existing &&
        password(app, login, false).as_deref() == Some(report.password.as_str())
    {
        return;
    }
    let who = match report.username.as_str() {
        "" => String::new(),
        username => format!(" for {username}"),
    };
    let (title, buttons): (_, &[&str]) = match existing {
        Some(_) => (
            format!("Update the saved password{who} on {host}?"),
            &["Update", "Not Now"],
        ),
        None => (
            format!("Save the password{who} on {host}?"),
            &["Save", "Not Now", "Never for This Site"],
        ),
    };
    ui::alert(
        Some(&window.ns),
        &title,
        "T-Shirt keeps it encrypted on this Mac and fills it in the next time you log in.",
        buttons,
        None,
        app.mtm,
        move |button| {
            crate::run_loop::defer(move |app| match button {
                0 => save(app, &host, &report),
                2 => {
                    app.change_settings(|settings| settings.never_save_passwords.push(host.clone()))
                },
                _ => {},
            });
        },
    );
}

/// Keep a login, replacing the password of the same account on the same site.
pub fn keep(app: &App, host: &str, username: &str, password: &str) -> Result<(), String> {
    let login = ExportedLogin {
        host: host.to_owned(),
        username: username.to_owned(),
        password: password.to_owned(),
    };
    keep_all(app, std::slice::from_ref(&login))?;
    crate::password_manager::refresh(app);
    Ok(())
}

/// Keep logins in the vault and the list of saved ones, all or none.
fn keep_all(app: &App, logins: &[ExportedLogin]) -> Result<(), String> {
    let mut stored = stored(app)?;
    for login in logins {
        vault::put(
            &mut stored,
            StoredLogin {
                host: login.host.clone(),
                username: login.username.clone(),
                password: login.password.clone(),
            },
        );
    }
    set_stored(app, &stored)?;
    let mut saved = saved(app);
    for login in logins {
        saved.push(SavedLogin {
            host: login.host.clone(),
            username: login.username.clone(),
        });
        // What an earlier version kept of it is out of date now.
        keychain_items::delete(None, &login.host, &login.username);
    }
    set_saved(app, saved);
    Ok(())
}

/// Every saved login with its password, and the saved logins whose passwords the keychain
/// still keeps from this build, which have none. Only for the password manager, once its user
/// proved they own the Mac.
pub fn all_with_passwords(
    app: &App,
) -> Result<(Vec<(SavedLogin, Option<String>)>, Vec<SavedLogin>), String> {
    let locked = move_from_keychain(app)?;
    let stored = stored(app)?;
    let logins = saved(app)
        .into_iter()
        .map(|login| {
            let password = vault::password_of(&stored, &login.host, &login.username);
            let password = password.map(str::to_owned);
            (login, password)
        })
        .collect();
    Ok((logins, locked))
}

fn save(app: &App, host: &str, report: &LoginReport) {
    match keep(app, host, &report.username, &report.password) {
        Ok(()) => {},
        Err(error) => {
            let window = app.front_window();
            ui::alert(
                window.as_ref().map(|window| &*window.ns),
                "Could not save the password",
                &error,
                &["OK"],
                None,
                app.mtm,
                |_| {},
            );
        },
    }
}

/// Keep the logins of a file exported by Passwords or another browser. Returns how many were
/// kept, and what went wrong, if anything did.
pub fn import(app: &App, logins: &[ExportedLogin]) -> (usize, Option<String>) {
    let result = keep_all(app, logins);
    crate::password_manager::refresh(app);
    match result {
        Ok(()) => (logins.len(), None),
        Err(error) => (0, Some(error)),
    }
}

/// The saved logins of the page's site, if passwords are filled in.
fn logins_of(app: &App, page: &Page) -> Vec<SavedLogin> {
    if !app.library.borrow().settings().save_passwords {
        return Vec::new();
    }
    let Some(host) = host_for_passwords(page) else {
        return Vec::new();
    };
    let logins = saved(app);
    logins_for(&logins, &host).into_iter().cloned().collect()
}

/// Get the page ready to suggest its saved logins, if it has any: when somebody clicks a field
/// of its login form, `suggest` is called.
pub fn fill(app: &App, page: &Page) {
    if !logins_of(app, page).is_empty() {
        page.webview.evaluate_apps_own_javascript(
            "window.__teeOfferLogin && window.__teeOfferLogin()",
            None,
        );
    }
}

/// Somebody clicked a field of the page's login form: suggest the site's saved logins below it.
/// Only their usernames are shown, and the page never sees them unless one is chosen.
pub fn suggest(app: &App, page: &Page, place: FieldPlace) {
    let logins = logins_of(app, page);
    if logins.is_empty() {
        return;
    }
    let mtm = app.mtm;
    let id = page.webview.id();
    let menu = ui::menu(mtm);
    for login in logins {
        let title = match login.username.is_empty() {
            true => "Login without a username".to_owned(),
            false => login.username.clone(),
        };
        let item = ui::menu_item(&title, true, mtm, move |_| {
            let login = login.clone();
            crate::run_loop::defer(move |_| fill_when_allowed(id, login));
        });
        item.setImage(ui::symbol("key.fill", 13.0).as_deref());
        menu.addItem(&item);
    }
    menu.addItem(&objc2_app_kit::NSMenuItem::separatorItem(mtm));
    menu.addItem(&ui::menu_item("Manage Passwords…", true, mtm, |_| {
        crate::run_loop::defer(crate::password_manager::show);
    }));

    // The page's pixels are points at its zoom. The view counts from its top left, like the page.
    let view = page.webview.view().clone();
    let zoom = f64::from(page.webview.page_zoom());
    let bounds = view.bounds();
    let x = (place.x * zoom).clamp(0.0, bounds.size.width);
    let below = ((place.y + place.height) * zoom + 4.0).clamp(0.0, bounds.size.height);
    let y = match view.isFlipped() {
        true => below,
        false => bounds.size.height - below,
    };
    menu.setMinimumWidth((place.width * zoom).min(bounds.size.width));
    // Tests choose from the menu themselves, as an open menu waits for a choice.
    #[cfg(feature = "automation")]
    {
        let _ = (view, x, y);
        SUGGESTIONS.with(|suggestions| suggestions.replace(Some(menu)));
    }
    // After this event, as the menu waits for a choice.
    #[cfg(not(feature = "automation"))]
    crate::run_loop::defer(move |_| {
        menu.popUpMenuPositioningItem_atLocation_inView(
            None,
            objc2_foundation::NSPoint::new(x, y),
            Some(&view),
        );
    });
}

#[cfg(feature = "automation")]
thread_local! {
    static SUGGESTIONS: std::cell::RefCell<Option<objc2::rc::Retained<objc2_app_kit::NSMenu>>> =
        const { std::cell::RefCell::new(None) };
}

/// The titles of the last suggested logins, or nothing when none were suggested.
#[cfg(feature = "automation")]
pub fn suggestions_for_test() -> Option<Vec<String>> {
    SUGGESTIONS.with(|suggestions| {
        let menu = suggestions.borrow().clone()?;
        Some(
            menu.itemArray()
                .iter()
                .map(|item| item.title().to_string())
                .collect(),
        )
    })
}

/// Choose the suggestion at an index, as a click in the menu would.
#[cfg(feature = "automation")]
pub fn choose_suggestion_for_test(index: isize) {
    if let Some(menu) = SUGGESTIONS.with(|suggestions| suggestions.take()) {
        menu.performActionForItemAtIndex(index);
    }
}

/// Somebody chose a saved login for a page: fill it in, once they prove they own the Mac.
fn fill_when_allowed(id: crate::engine::WebViewId, login: SavedLogin) {
    crate::auth::authenticate(
        &format!("fill in your password for {}", login.host),
        move |is_owner| {
            if !is_owner {
                return;
            }
            crate::run_loop::defer(move |app| {
                let page = app
                    .windows()
                    .into_iter()
                    .find_map(|window| Some(window.page_of(id)?.1));
                // The page may have gone somewhere else meanwhile.
                if let Some(page) = page &&
                    logins_of(app, &page).contains(&login)
                {
                    fill_now(app, &page, &login);
                }
            });
        },
    );
}

fn fill_now(app: &App, page: &Page, login: &SavedLogin) {
    let Some(password) = password(app, login, true) else {
        return;
    };
    let details = serde_json::json!({ "username": login.username, "password": password });
    page.webview.evaluate_apps_own_javascript(
        format!("window.__teeFillLogin && window.__teeFillLogin({details})"),
        None,
    );
}

/// Give a page the script that reports logins, unless it is private.
pub fn prepare_page(webview: &crate::engine::WebView) {
    if !webview.is_private() {
        crate::engine::add_script(&webview.content_controller(), SCRIPT, false, true, false);
    }
}

/// Forget a saved login, and its password.
pub fn forget(app: &App, login: &SavedLogin) {
    let result = stored(app).and_then(|mut stored| {
        stored.retain(|other| other.host != login.host || other.username != login.username);
        set_stored(app, &stored)
    });
    if let Err(error) = result {
        log::warn!("Could not forget a password: {error}");
    }
    keychain_items::delete(None, &login.host, &login.username);
    let mut logins = saved(app);
    logins.retain(|other| other != login);
    set_saved(app, logins);
    crate::password_manager::refresh(app);
}
