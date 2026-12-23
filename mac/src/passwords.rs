/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Saved passwords, kept in the keychain like Safari's.
//!
//! A script in every page reports logins to the app (see `passwords.js`), and the app offers
//! to save them. The library keeps which sites have which accounts, so that the keychain, which
//! may ask the user for permission, is only asked for a password where there is one.

use std::rc::Rc;

use linktree::logins::{ExportedLogin, LoginReport, SavedLogin, logins_for};
use security_framework::passwords::{
    delete_internet_password, get_internet_password, set_internet_password,
};
use security_framework_sys::base::errSecItemNotFound;
use security_framework_sys::keychain::{SecAuthenticationType, SecProtocolType};

use crate::app::App;
use crate::page::Page;
use crate::ui;
use crate::window::BrowserWindow;

/// The script that reports logins and fills them in, which every page gets.
pub const SCRIPT: &str = include_str!("passwords.js");

const KEY: &str = "logins";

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

fn keychain_password(login: &SavedLogin) -> Option<String> {
    get_internet_password(
        &login.host,
        None,
        &login.username,
        "",
        None,
        SecProtocolType::HTTPS,
        SecAuthenticationType::HTMLForm,
    )
    .ok()
    .and_then(|bytes| String::from_utf8(bytes).ok())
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
        keychain_password(login).as_deref() == Some(report.password.as_str())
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
        "T-Shirt keeps it in your keychain and fills it in the next time you log in.",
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

/// Keep a login in the keychain, replacing the password of the same account on the same site.
pub fn keep(app: &App, host: &str, username: &str, password: &str) -> Result<(), String> {
    set_internet_password(
        host,
        None,
        username,
        "",
        None,
        SecProtocolType::HTTPS,
        SecAuthenticationType::HTMLForm,
        password.as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    let mut logins = saved(app);
    logins.push(SavedLogin {
        host: host.to_owned(),
        username: username.to_owned(),
    });
    set_saved(app, logins);
    crate::password_manager::refresh(app);
    Ok(())
}

/// Every saved login with its password, read from the keychain. Only for the password manager,
/// once its user proved they own the Mac.
pub fn all_with_passwords(app: &App) -> Vec<(SavedLogin, String)> {
    saved(app)
        .into_iter()
        .map(|login| {
            let password = keychain_password(&login).unwrap_or_default();
            (login, password)
        })
        .collect()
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
/// kept, and the first error from the keychain, if any.
pub fn import(app: &App, logins: &[ExportedLogin]) -> (usize, Option<String>) {
    let mut saved = saved(app);
    let mut error = None;
    let mut count = 0;
    for login in logins {
        let result = set_internet_password(
            &login.host,
            None,
            &login.username,
            "",
            None,
            SecProtocolType::HTTPS,
            SecAuthenticationType::HTMLForm,
            login.password.as_bytes(),
        );
        match result {
            Ok(()) => {
                count += 1;
                saved.push(SavedLogin {
                    host: login.host.clone(),
                    username: login.username.clone(),
                });
            },
            Err(failure) => {
                error.get_or_insert_with(|| failure.to_string());
            },
        }
    }
    set_saved(app, saved);
    crate::password_manager::refresh(app);
    (count, error)
}

/// The saved login of the page's site, if there is one and passwords are filled in.
fn login_for(app: &App, page: &Page) -> Option<SavedLogin> {
    if !app.library.borrow().settings().save_passwords {
        return None;
    }
    let host = host_for_passwords(page)?;
    let logins = saved(app);
    logins_for(&logins, &host).into_iter().next().cloned()
}

/// Get the page ready to ask for its saved login, if there is one: when somebody starts to use
/// its login form, `fill_when_allowed` is called.
pub fn fill(app: &App, page: &Page) {
    if login_for(app, page).is_some() {
        page.webview.evaluate_apps_own_javascript(
            "window.__teeOfferLogin && window.__teeOfferLogin()",
            None,
        );
    }
}

/// Somebody started to use the login form of a page: fill in its saved login, once they prove
/// they own the Mac.
pub fn fill_when_allowed(app: &App, page: &Page) {
    let Some(login) = login_for(app, page) else {
        return;
    };
    let id = page.webview.id();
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
                    login_for(app, &page).as_ref() == Some(&login)
                {
                    fill_now(&page, &login);
                }
            });
        },
    );
}

fn fill_now(page: &Page, login: &SavedLogin) {
    let Some(password) = keychain_password(login) else {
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

/// Forget a saved login, in the keychain too.
pub fn forget(app: &App, login: &SavedLogin) {
    let result = delete_internet_password(
        &login.host,
        None,
        &login.username,
        "",
        None,
        SecProtocolType::HTTPS,
        SecAuthenticationType::HTMLForm,
    );
    if let Err(error) = result &&
        error.code() != errSecItemNotFound
    {
        log::warn!("Could not delete a password from the keychain: {error}");
    }
    let mut logins = saved(app);
    logins.retain(|other| other != login);
    set_saved(app, logins);
    crate::password_manager::refresh(app);
}
