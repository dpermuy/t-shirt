/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What pages ask the user, the app's way: dialogs, names and passwords, files, permissions and
//! links for other apps. Menus and color pickers of pages are WebKit's own.

use std::path::PathBuf;
use std::rc::Rc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSSecureTextField, NSTextField, NSView};
use url::Url;

use crate::app::App;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

/// What a page asks with `alert()`, `confirm()` or `prompt()`.
pub enum DialogKind {
    Alert,
    Confirm,
    /// With the text to start from.
    Prompt(String),
}

/// What the user answered a dialog of a page: whether they agreed and, for a prompt, the text.
pub type DialogAnswer = (bool, Option<String>);

/// Show what a page says or asks. `done` gets the answer.
pub fn page_dialog(
    app: &App,
    window: &Rc<BrowserWindow>,
    url: Option<Url>,
    kind: DialogKind,
    message: &str,
    done: impl FnOnce(DialogAnswer) + 'static,
) {
    // Say who is talking, so that nobody takes this for a message from the app.
    let title = format!("{} says", site_name(url));
    let message: String = message.chars().take(2000).collect();
    let (buttons, field): (&[_], _) = match &kind {
        DialogKind::Alert => (&["OK"], None),
        DialogKind::Confirm => (&["OK", "Cancel"], None),
        DialogKind::Prompt(value) => {
            let field = text_field(false, app.mtm);
            field.setStringValue(&ui::string(value));
            (&["OK", "Cancel"], Some(field))
        },
    };
    let accessory = field.clone();
    ui::alert(
        Some(&window.ns),
        &title,
        &message,
        buttons,
        accessory.as_deref().map(|field| field as &NSView),
        app.mtm,
        move |button| {
            let text = field.map(|field| field.stringValue().to_string());
            done((button == 0, text));
        },
    );
}

fn text_field(is_secret: bool, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let field = match is_secret {
        true => Retained::into_super(NSSecureTextField::new(mtm)),
        false => NSTextField::new(mtm),
    };
    field.setFrame(rect(0.0, 0.0, 240.0, 24.0));
    field
}

pub fn site_name(url: Option<Url>) -> String {
    url.as_ref()
        .and_then(|url| url.host_str())
        .unwrap_or("This page")
        .to_owned()
}

/// Ask for a name and password that a site or proxy wants. `done` gets them, or nothing.
pub fn ask_password(
    app: &App,
    window: &Rc<BrowserWindow>,
    who: &str,
    is_encrypted: bool,
    done: impl FnOnce(Option<(String, String)>) + 'static,
) {
    let mtm = app.mtm;
    let name = text_field(false, mtm);
    name.setPlaceholderString(Some(&ui::string("Name")));
    let password = text_field(true, mtm);
    password.setPlaceholderString(Some(&ui::string("Password")));
    let fields = LayoutView::new(mtm);
    fields.setFrame(rect(0.0, 0.0, 240.0, 56.0));
    password.setFrame(rect(0.0, 32.0, 240.0, 24.0));
    fields.addSubview(&name);
    fields.addSubview(&password);
    let warning = match is_encrypted {
        true => "",
        false => "Your password will be sent without encryption.",
    };
    ui::alert(
        Some(&window.ns),
        &format!("{who} asks for a name and password"),
        warning,
        &["Sign In", "Cancel"],
        Some(&fields),
        mtm,
        move |button| match button {
            0 => done(Some((
                name.stringValue().to_string(),
                password.stringValue().to_string(),
            ))),
            _ => done(None),
        },
    );
}

/// Ask whether a site may do something, such as "use your camera". `done` gets the answer.
pub fn ask_permission(
    app: &App,
    window: &Rc<BrowserWindow>,
    url: Option<Url>,
    wish: &str,
    done: impl FnOnce(bool) + 'static,
) {
    ui::alert(
        Some(&window.ns),
        &format!("{} wants to {wish}", site_name(url)),
        "",
        &["Don’t Allow", "Allow"],
        None,
        app.mtm,
        move |button| done(button == 1),
    );
}

/// Let the user choose files for a page. `done` gets them, or nothing if the user cancelled.
pub fn pick_files(
    app: &App,
    window: &Rc<BrowserWindow>,
    allows_many: bool,
    allows_folders: bool,
    done: impl FnOnce(Option<Vec<PathBuf>>) + 'static,
) {
    let panel = NSOpenPanel::openPanel(app.mtm);
    panel.setAllowsMultipleSelection(allows_many);
    panel.setCanChooseDirectories(allows_folders);
    let chosen = panel.clone();
    let done = std::cell::Cell::new(Some(done));
    let handler = RcBlock::new(move |response| {
        let Some(done) = done.take() else {
            return;
        };
        if response != NSModalResponseOK {
            return done(None);
        }
        let paths = chosen
            .URLs()
            .iter()
            .filter_map(|url| url.path().map(|path| PathBuf::from(path.to_string())))
            .collect();
        done(Some(paths));
    });
    panel.beginSheetModalForWindow_completionHandler(&window.ns, &handler);
}

/// Links such as `mailto:` belong to other apps. Only open them if the user agrees, as pages can
/// follow links on their own.
pub fn offer_external(app: &App, window: &Rc<BrowserWindow>, url: String) {
    let shown: String = url.chars().take(200).collect();
    ui::alert(
        Some(&window.ns),
        "Open this link in another app?",
        &shown,
        &["Open", "Cancel"],
        None,
        app.mtm,
        move |button| {
            if button == 0 {
                ui::open_externally(&url);
            }
        },
    );
}
