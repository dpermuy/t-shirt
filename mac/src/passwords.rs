/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved passwords, sealed together with a key kept in the keychain.
//!
//! A script in every page reports logins to the app (see `passwords.js`), and the app offers
//! to save them. The passwords and the names of their sites are sealed together in the library
//! (see `linktree::vault`), and only their key is in the keychain, which asks for it at most once
//! after each update.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use linktree::logins::{
    ExportedLogin, FieldPlace, LoginReport, SavedLogin, host_for_passwords, logins_for,
};
use linktree::sync::logins::Unlocked;
use linktree::vault::{self, EarlierLogin, KEY_LENGTH, StoredLogin, Vault};
use security_framework::random::SecRandom;
use url::Url;

use crate::app::App;
use crate::key_store;
use crate::keychain_items;
use crate::page::Page;
use crate::ui;
use crate::window::BrowserWindow;

/// Logins with their passwords, and earlier ones.
pub type WithPasswords = (Vec<(SavedLogin, Option<String>)>, Vec<EarlierLogin>);

/// The script that reports logins and fills them in, which every page gets.
pub const SCRIPT: &str = include_str!("passwords.js");

thread_local! {
    static VAULT_KEY: Cell<Option<[u8; KEY_LENGTH]>> = const { Cell::new(None) };
    /// macOS did not give out the key, and is not asked again until the person wants something
    /// with their passwords, as pages would ask all the time.
    static IS_REFUSED: Cell<bool> = const { Cell::new(false) };
    /// Which logins there are, as every page wants to know.
    static SAVED: RefCell<Option<Vec<SavedLogin>>> = const { RefCell::new(None) };
}

/// List a login as saved, as versions up to 1.3 did beside its keychain item.
#[cfg(feature = "automation")]
pub fn list_for_test(app: &App, host: &str, username: &str) {
    let login = SavedLogin {
        host: host.to_owned(),
        username: username.to_owned(),
    };
    if let Err(error) = change(app, |vault| vault.add_listed(vec![login])) {
        log::warn!("Could not list a login: {error}");
    }
}

/// The saved logins and the earlier ones, with their passwords, which are not real in tests.
#[cfg(feature = "automation")]
pub fn describe_for_test(app: &App) -> String {
    match read(app) {
        Ok(mut vault) => {
            vault.logins.sort_by(|a, b| (&a.host, &a.username).cmp(&(&b.host, &b.username)));
            let show = |login: &StoredLogin| {
                format!("{} {} {}", login.host, login.username, login.password)
            };
            let logins: Vec<_> = vault.logins.iter().map(show).collect();
            let earlier: Vec<_> = vault.earlier.iter().map(|earlier| show(&earlier.login)).collect();
            format!("[{}] earlier [{}]", logins.join(", "), earlier.join(", "))
        },
        Err(error) => error,
    }
}

/// Every saved login, without passwords.
pub fn saved(app: &App) -> Vec<SavedLogin> {
    if let Some(saved) = SAVED.with_borrow(Clone::clone) {
        return saved;
    }
    match read(app) {
        Ok(vault) => {
            let saved = vault.saved();
            SAVED.set(Some(saved.clone()));
            saved
        },
        Err(error) => {
            log::warn!("Could not read the saved passwords: {error}");
            Vec::new()
        },
    }
}

/// The person wants something with their passwords, so macOS may be asked for the key again.
pub fn ask_again() {
    IS_REFUSED.set(false);
}

/// The key of the vault, from the keychain, made the first time there is something to seal.
fn vault_key(app: &App, may_make: bool) -> Result<[u8; KEY_LENGTH], String> {
    if let Some(key) = VAULT_KEY.get() {
        return Ok(key);
    }
    const REFUSED: &str = "macOS did not let T-Shirt use the key of your saved passwords.";
    if IS_REFUSED.get() {
        return Err(REFUSED.to_owned());
    }
    let key = match key_store::read(app, key_store::VAULT) {
        Ok(Some(bytes)) => <[u8; KEY_LENGTH]>::try_from(bytes).map_err(|_| {
            "The key of your saved passwords in the keychain is damaged.".to_owned()
        })?,
        Ok(None) if may_make => {
            let key = random()?;
            key_store::write(app, key_store::VAULT, &key)
                .map_err(|()| "macOS could not keep a key for your passwords.".to_owned())?;
            key
        },
        Ok(None) => {
            return Err("The key of your saved passwords is missing from the keychain.".to_owned());
        },
        Err(()) => {
            IS_REFUSED.set(true);
            return Err(REFUSED.to_owned());
        },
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

/// Everything about passwords. Without any, this does not ask the keychain.
fn read(app: &App) -> Result<Vault, String> {
    let sealed = app.library.borrow().store().sealed_vault();
    let (sealed, listed) = sealed.map_err(|error| error.to_string())?;
    let mut vault = match sealed {
        None => Vault::default(),
        Some(sealed) => {
            vault::open(&vault_key(app, false)?, &sealed).map_err(|error| error.to_string())?
        },
    };
    if !listed.is_empty() {
        vault.add_listed(listed);
        // Any change moves the list into the vault. Not now, as the library may be in use.
        crate::run_loop::defer(|app| {
            if let Err(error) = change(app, |_| {}) {
                log::warn!("Could not move the list of logins into the vault: {error}");
            }
        });
    }
    Ok(vault)
}

/// Everything about passwords, for a change to it.
pub fn unlocked(app: &App) -> Result<Unlocked<'static>, String> {
    let vault = read(app)?;
    let is_there = app.library.borrow().store().sealed_vault();
    let is_there = is_there.is_ok_and(|(sealed, _)| sealed.is_some());
    vault_key(app, !is_there)?;
    Ok(Unlocked {
        vault,
        seal: &|vault| {
            let key = VAULT_KEY.get().ok_or("The saved passwords are locked.")?;
            Ok(vault::seal(&key, &random()?, vault))
        },
    })
}

/// Change something about passwords, all or nothing.
fn change(app: &App, change: impl FnOnce(&mut Vault)) -> Result<(), String> {
    let unlocked = unlocked(app)?;
    let changed = app.library.borrow_mut().change_vault(unlocked, change);
    changed.map_err(|error| error.to_string())?;
    SAVED.set(None);
    crate::sync::changed(app);
    Ok(())
}

/// A sync may have changed the saved passwords.
pub fn synced(app: &App) {
    SAVED.set(None);
    crate::password_manager::refresh(app);
}

/// The password of a saved login, if the vault has it. Versions up to 1.3 kept passwords in
/// the keychain instead, where this build cannot read them without asking for each one, so
/// those logins have none until they are imported again.
fn password(app: &App, login: &SavedLogin) -> Option<String> {
    match read(app) {
        Ok(vault) => {
            vault::password_of(&vault.logins, &login.host, &login.username).map(str::to_owned)
        },
        Err(error) => {
            log::warn!("Could not read the saved passwords: {error}");
            None
        },
    }
}

/// Delete what versions up to 1.3 kept of a login. Tests leave the keychain alone, unless they
/// are about this.
fn delete_old_item(host: &str, username: &str) {
    if cfg!(feature = "automation") && std::env::var_os("T_SHIRT_TEST_OLD_ITEMS").is_none() {
        return;
    }
    keychain_items::delete(None, host, username);
}

/// A page of `site` reported a login: offer to save it, unless it is saved already.
pub fn offer_to_save(
    app: &App,
    window: &Rc<BrowserWindow>,
    site: Option<&Url>,
    report: LoginReport,
) {
    if window.is_private {
        return;
    }
    let Some(host) = site.and_then(host_for_passwords) else {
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
        password(app, login).as_deref() == Some(report.password.as_str())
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
        match crate::sync::choices(app).passwords {
            true => {
                "T-Shirt keeps it encrypted, also on your other Macs, and fills it in the next \
                 time you log in."
            },
            false => {
                "T-Shirt keeps it encrypted on this Mac and fills it in the next time you log in."
            },
        },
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

/// Keep logins in the vault, all or none.
fn keep_all(app: &App, logins: &[ExportedLogin]) -> Result<(), String> {
    change(app, |vault| {
        for login in logins {
            vault.put(StoredLogin {
                host: login.host.clone(),
                username: login.username.clone(),
                password: login.password.clone(),
            });
        }
    })?;
    for login in logins {
        // What an earlier version kept of it is out of date now.
        delete_old_item(&login.host, &login.username);
    }
    Ok(())
}

/// Go back to a password that a sync replaced, or to a login that it deleted.
pub fn restore(app: &App, login: StoredLogin) -> Result<(), String> {
    change(app, |vault| vault.restore(login, crate::sync::now()))?;
    crate::password_manager::refresh(app);
    Ok(())
}

/// Every saved login with its password, if the vault has it, and what a sync replaced or deleted
/// lately. Only for the password manager, once its user proved they own the Mac.
pub fn all_with_passwords(app: &App) -> Result<WithPasswords, String> {
    let vault = read(app)?;
    let logins = vault
        .saved()
        .into_iter()
        .map(|login| {
            let password = vault::password_of(&vault.logins, &login.host, &login.username);
            let password = password.map(str::to_owned);
            (login, password)
        })
        .collect();
    Ok((logins, vault.earlier))
}

fn save(app: &App, host: &str, report: &LoginReport) {
    ask_again();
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

/// The saved logins of a site, if passwords are filled in.
fn logins_of(app: &App, site: Option<&Url>) -> Vec<SavedLogin> {
    if !app.library.borrow().settings().save_passwords {
        return Vec::new();
    }
    let Some(host) = site.and_then(host_for_passwords) else {
        return Vec::new();
    };
    let logins = saved(app);
    logins_for(&logins, &host).into_iter().cloned().collect()
}

/// Get the page ready to suggest its saved logins, if it has any: when somebody clicks a field
/// of its login form, `suggest` is called.
pub fn fill(app: &App, page: &Page) {
    if !logins_of(app, page.webview.url().as_ref()).is_empty() {
        page.webview.evaluate_apps_own_javascript(
            "window.__teeOfferLogin && window.__teeOfferLogin()",
            None,
        );
    }
}

/// Somebody clicked a field of the login form of a page of `site`: suggest the site's saved logins
/// below it.
/// Only their usernames are shown, and the page never sees them unless one is chosen.
pub fn suggest(app: &App, page: &Page, site: Option<&Url>, place: FieldPlace) {
    let logins = logins_of(app, site);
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
                    let Some(site) = page.webview.url() &&
                    let Some(host) = host_for_passwords(&site) &&
                    logins_of(app, Some(&site)).contains(&login)
                {
                    fill_now(app, &page, &host, &login);
                }
            });
        },
    );
}

/// Fill in a login on a page of `host`. The script checks that itself, as the page may go away
/// before it runs.
fn fill_now(app: &App, page: &Page, host: &str, login: &SavedLogin) {
    let Some(password) = password(app, login) else {
        return;
    };
    let details = serde_json::json!({
        "host": host,
        "username": login.username,
        "password": password,
    });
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
    forget_all(app, std::slice::from_ref(login));
}

/// Forget saved logins, and their passwords, with what versions up to 1.3 kept of them.
pub fn forget_all(app: &App, forgotten: &[SavedLogin]) {
    let result = change(app, |vault| {
        for login in forgotten {
            vault.forget(&login.host, &login.username);
        }
    });
    if let Err(error) = result {
        log::warn!("Could not forget a password: {error}");
    }
    for login in forgotten {
        delete_old_item(&login.host, &login.username);
    }
    crate::password_manager::refresh(app);
}
