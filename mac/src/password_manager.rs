/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The window of saved passwords: a list to search on the left, the chosen login on the right.
//! It only opens once the person at the Mac proved they own it, every time, and forgets the
//! passwords that it read when it closes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use linktree::logins::{SavedLogin, is_weak, reused};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBox, NSBoxType, NSColor, NSScrollView, NSSearchField, NSSecureTextField,
    NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSSize, ns_string};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};

/// The width of the list.
const LIST_WIDTH: f64 = 300.0;
const ROW_HEIGHT: f64 = 52.0;
/// Room around what the right side shows.
const PADDING: f64 = 32.0;

/// A saved login with its password, and what is wrong with it.
struct Entry {
    login: SavedLogin,
    /// None where the keychain keeps it from this build, or it could not be read.
    password: Option<String>,
    is_weak: bool,
    is_reused: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Viewing,
    Editing,
    Adding,
}

struct Manager {
    window: Retained<NSWindow>,
    _delegate: Retained<ManagerDelegate>,
    search: Retained<NSSearchField>,
    list: Retained<LayoutView>,
    detail: Retained<LayoutView>,
    count: Retained<NSTextField>,
    entries: RefCell<Vec<Entry>>,
    /// The logins whose passwords an earlier version left in the keychain, which this build may
    /// not read yet.
    locked: RefCell<Vec<SavedLogin>>,
    selected: RefCell<Option<SavedLogin>>,
    mode: Cell<Mode>,
    is_revealed: Cell<bool>,
    /// The fields of the login being edited or added: site, username and password.
    fields: RefCell<Option<[Retained<NSTextField>; 3]>>,
}

thread_local! {
    static MANAGER: RefCell<Option<Rc<Manager>>> = const { RefCell::new(None) };
    static IS_ASKING: Cell<bool> = const { Cell::new(false) };
}

fn manager() -> Option<Rc<Manager>> {
    MANAGER.with(|manager| manager.borrow().clone())
}

define_class!(
    /// Forgets the passwords when the window closes.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSPasswordManagerDelegate"]
    struct ManagerDelegate;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for ManagerDelegate {}

    // SAFETY: The method has the right signature.
    unsafe impl NSWindowDelegate for ManagerDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _: &NSNotification) {
            // Not while the window is still closing.
            defer(|_| {
                MANAGER.with(|manager| manager.borrow_mut().take());
            });
        }
    }
);

impl ManagerDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

/// Open the window of saved passwords, once the person at the Mac proves they own it.
pub fn show(app: &App) {
    if let Some(manager) = manager() {
        manager.window.makeKeyAndOrderFront(None);
        return;
    }
    let _ = app;
    if IS_ASKING.replace(true) {
        return;
    }
    crate::auth::authenticate("show your saved passwords", |is_owner| {
        IS_ASKING.set(false);
        if is_owner {
            defer(open);
        }
    });
}

/// Read the passwords again, if the window is open, after they changed.
pub fn refresh(app: &App) {
    if let Some(manager) = manager() {
        manager.load(app);
        manager.show_list();
        manager.show_detail();
    }
}

fn open(app: &App) {
    let mtm = app.mtm;
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::Miniaturizable;
    // SAFETY: The window is not released when it closes; the manager keeps it until then.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, 860.0, 560.0),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(ns_string!("Passwords"));
    window.setMinSize(NSSize::new(680.0, 420.0));
    let delegate = ManagerDelegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    let search = NSSearchField::new(mtm);
    search.setPlaceholderString(Some(ns_string!("Search sites and usernames")));
    search.setSendsSearchStringImmediately(true);
    ui::on_action(&search, |_| {
        if let Some(manager) = manager() {
            manager.follow_search();
        }
    });
    let list = LayoutView::new(mtm);
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setDocumentView(Some(&list));
    let count = ui::label("", 12.0, mtm);
    count.setTextColor(Some(&NSColor::secondaryLabelColor()));
    let add = ui::text_button("New Login", mtm, |_| {
        if let Some(manager) = manager() {
            manager.is_revealed.set(false);
            manager.mode.set(Mode::Adding);
            manager.show_detail();
        }
    });
    let import = ui::text_button("Import…", mtm, |sender| {
        let window = sender
            .downcast_ref::<NSView>()
            .and_then(|view| view.window());
        if let Some(window) = window {
            crate::settings::import_passwords(&window);
        }
    });
    let line = NSBox::new(mtm);
    line.setBoxType(NSBoxType::Custom);
    line.setBorderWidth(0.0);
    line.setFillColor(&NSColor::separatorColor());
    let detail = LayoutView::new(mtm);
    // What the right side shows follows its width, except while something is typed into it.
    detail.set_layout(|_| {
        if let Some(manager) = manager() &&
            manager.mode.get() == Mode::Viewing
        {
            manager.show_detail();
        }
    });

    let content = LayoutView::new(mtm);
    for view in [
        &*search as &NSView,
        &scroll,
        &count,
        &add,
        &import,
        &line,
        &detail,
    ] {
        content.addSubview(view);
    }
    {
        let (search, scroll, count, add, import, line, detail) = (
            search.clone(),
            scroll.clone(),
            count.clone(),
            add.clone(),
            import.clone(),
            line.clone(),
            detail.clone(),
        );
        content.set_layout(move |view| {
            let NSSize { width, height } = view.frame().size;
            search.setFrame(rect(12.0, 12.0, LIST_WIDTH - 24.0, 28.0));
            scroll.setFrame(rect(0.0, 50.0, LIST_WIDTH, height - 50.0 - 44.0));
            add.setFrame(rect(8.0, height - 38.0, 110.0, 30.0));
            import.setFrame(rect(118.0, height - 38.0, 90.0, 30.0));
            count.setFrame(rect(210.0, height - 31.0, LIST_WIDTH - 222.0, 16.0));
            count.setAlignment(objc2_app_kit::NSTextAlignment::Right);
            line.setFrame(rect(LIST_WIDTH, 0.0, 1.0, height));
            detail.setFrame(rect(
                LIST_WIDTH + 1.0,
                0.0,
                width - LIST_WIDTH - 1.0,
                height,
            ));
        });
    }
    window.setContentView(Some(&content));

    let manager = Rc::new(Manager {
        window: window.clone(),
        _delegate: delegate,
        search,
        list,
        detail,
        count,
        entries: RefCell::default(),
        locked: RefCell::default(),
        selected: RefCell::default(),
        mode: Cell::new(Mode::Viewing),
        is_revealed: Cell::new(false),
        fields: RefCell::default(),
    });
    manager.load(app);
    *manager.selected.borrow_mut() = manager.visible().first().cloned();
    manager.show_list();
    manager.show_detail();
    MANAGER.with(|slot| *slot.borrow_mut() = Some(manager.clone()));
    window.center();
    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&manager.search));
    if !manager.locked.borrow().is_empty() {
        defer(|_| {
            if let Some(manager) = self::manager() {
                manager.ask_to_unlock();
            }
        });
    }
}

impl Manager {
    fn load(&self, app: &App) {
        let (logins, locked) = match crate::passwords::all_with_passwords(app) {
            Ok(found) => found,
            Err(error) => {
                log::warn!("Could not read the saved passwords: {error}");
                let logins = crate::passwords::saved(app);
                (
                    logins.into_iter().map(|login| (login, None)).collect(),
                    Vec::new(),
                )
            },
        };
        *self.locked.borrow_mut() = locked;
        let known: Vec<(&SavedLogin, &str)> = logins
            .iter()
            .filter_map(|(login, password)| Some((login, password.as_deref()?)))
            .collect();
        let mut reused = reused(&known).into_iter();
        let entries = logins
            .iter()
            .map(|(login, password)| Entry {
                login: login.clone(),
                password: password.clone(),
                is_weak: password.as_deref().is_some_and(is_weak),
                is_reused: password.is_some() && reused.next().unwrap_or(false),
            })
            .collect();
        *self.entries.borrow_mut() = entries;
        let is_gone =
            self.selected.borrow().as_ref().is_some_and(|selected| {
                !self.entries.borrow().iter().any(|e| e.login == *selected)
            });
        if is_gone {
            *self.selected.borrow_mut() = None;
        }
    }

    /// The logins that match what is searched for, in order.
    fn visible(&self) -> Vec<SavedLogin> {
        let query = self.search.stringValue().to_string().trim().to_lowercase();
        self.entries
            .borrow()
            .iter()
            .filter(|entry| {
                query.is_empty() ||
                    entry.login.host.to_lowercase().contains(&query) ||
                    entry.login.username.to_lowercase().contains(&query)
            })
            .map(|entry| entry.login.clone())
            .collect()
    }

    /// Show what matches the search, and the first of it when the chosen login does not.
    fn follow_search(&self) {
        let visible = self.visible();
        let selected = self.selected.borrow().clone();
        match visible.first() {
            Some(first) if !selected.is_some_and(|selected| visible.contains(&selected)) => {
                self.select(first.clone());
            },
            _ => self.show_list(),
        }
    }

    fn select(&self, login: SavedLogin) {
        *self.selected.borrow_mut() = Some(login);
        self.mode.set(Mode::Viewing);
        self.is_revealed.set(false);
        self.show_list();
        self.show_detail();
    }

    fn show_list(&self) {
        let mtm = self.window.mtm();
        for view in self.list.subviews().iter() {
            view.removeFromSuperview();
        }
        let visible = self.visible();
        let entries = self.entries.borrow();
        let selected = self.selected.borrow().clone();
        for (index, login) in visible.iter().enumerate() {
            let Some(entry) = entries.iter().find(|entry| entry.login == *login) else {
                continue;
            };
            let top = index as f64 * ROW_HEIGHT;
            if selected.as_ref() == Some(login) {
                let fill = NSBox::new(mtm);
                fill.setBoxType(NSBoxType::Custom);
                fill.setBorderWidth(0.0);
                fill.setCornerRadius(6.0);
                fill.setFillColor(&NSColor::controlAccentColor().colorWithAlphaComponent(0.22));
                fill.setFrame(rect(8.0, top + 2.0, LIST_WIDTH - 16.0, ROW_HEIGHT - 4.0));
                self.list.addSubview(&fill);
            }
            let host = ui::label(&login.host, 13.0, mtm);
            host.setFont(Some(&ui::bold_font(13.0)));
            host.setFrame(rect(20.0, top + 8.0, LIST_WIDTH - 60.0, 18.0));
            self.list.addSubview(&host);
            let username = match login.username.as_str() {
                "" => "No username",
                username => username,
            };
            let username = ui::label(username, 12.0, mtm);
            username.setTextColor(Some(&NSColor::secondaryLabelColor()));
            username.setFrame(rect(20.0, top + 27.0, LIST_WIDTH - 60.0, 16.0));
            self.list.addSubview(&username);
            if entry.is_weak || entry.is_reused {
                let warning = ui::label("!", 13.0, mtm);
                warning.setFont(Some(&ui::bold_font(13.0)));
                warning.setTextColor(Some(&NSColor::systemOrangeColor()));
                warning.setFrame(rect(LIST_WIDTH - 36.0, top + 17.0, 14.0, 18.0));
                self.list.addSubview(&warning);
            }
            let login = login.clone();
            let button = ui::text_button("", mtm, move |_| {
                let login = login.clone();
                if let Some(manager) = manager() {
                    manager.select(login);
                }
            });
            button.setBordered(false);
            button.setTransparent(true);
            button.setFrame(rect(0.0, top, LIST_WIDTH, ROW_HEIGHT));
            self.list.addSubview(&button);
        }
        let height = (visible.len() as f64 * ROW_HEIGHT).max(10.0);
        self.list.setFrame(rect(0.0, 0.0, LIST_WIDTH, height));
        let total = entries.len();
        self.count
            .setStringValue(&ui::string(&match (visible.len(), total) {
                (_, 1) => "1 login".to_owned(),
                (shown, total) if shown == total => format!("{total} logins"),
                (shown, total) => format!("{shown} of {total}"),
            }));
    }

    fn show_detail(&self) {
        let mtm = self.window.mtm();
        for view in self.detail.subviews().iter() {
            view.removeFromSuperview();
        }
        *self.fields.borrow_mut() = None;
        let width = self.detail.frame().size.width.max(360.0);
        let inner = width - 2.0 * PADDING;
        let mode = self.mode.get();
        let entries = self.entries.borrow();
        let entry = self
            .selected
            .borrow()
            .as_ref()
            .and_then(|selected| entries.iter().find(|entry| entry.login == *selected));
        let caption = |text: &str, top: f64| {
            let label = ui::label(text, 12.0, mtm);
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            label.setFrame(rect(PADDING, top, inner, 16.0));
            self.detail.addSubview(&label);
        };
        let button = |title: &str, left: f64, top: f64, width: f64, action: fn(&Manager)| {
            let button = ui::text_button(title, mtm, move |_| {
                if let Some(manager) = manager() {
                    action(&manager);
                }
            });
            button.setFrame(rect(left, top, width, 30.0));
            self.detail.addSubview(&button);
            button
        };
        if mode != Mode::Viewing {
            let title = match mode {
                Mode::Adding => "New login",
                _ => "Edit login",
            };
            let heading = ui::label(title, 26.0, mtm);
            heading.setFont(Some(&ui::display_font(26.0, 0.23)));
            heading.setFrame(rect(PADDING, PADDING, inner, 34.0));
            self.detail.addSubview(&heading);
            let mut top = PADDING + 58.0;
            let make = |label: &str, value: &str, is_secret: bool, top: f64, enabled: bool| {
                caption(label, top);
                let field: Retained<NSTextField> = match is_secret {
                    true => objc2::rc::Retained::into_super(NSSecureTextField::new(mtm)),
                    false => NSTextField::new(mtm),
                };
                field.setStringValue(&ui::string(value));
                field.setFont(Some(&ui::font(14.0, 0.0)));
                field.setEnabled(enabled);
                field.setFrame(rect(PADDING, top + 20.0, inner.min(420.0), 26.0));
                self.detail.addSubview(&field);
                field
            };
            let (host, username, password) = match (mode, entry) {
                (Mode::Editing, Some(entry)) => (
                    entry.login.host.as_str(),
                    entry.login.username.as_str(),
                    entry.password.as_deref().unwrap_or_default(),
                ),
                _ => ("", "", ""),
            };
            let site = make("Website", host, false, top, mode == Mode::Adding);
            site.setPlaceholderString(Some(ns_string!("example.com")));
            top += 64.0;
            let username = make("Username", username, false, top, true);
            top += 64.0;
            let password = make("Password", password, true, top, true);
            top += 76.0;
            button("Save", PADDING - 6.0, top, 90.0, Manager::save);
            button("Cancel", PADDING + 88.0, top, 90.0, |manager| {
                manager.mode.set(Mode::Viewing);
                manager.show_detail();
            });
            let first = match mode {
                Mode::Adding => &site,
                _ => &password,
            };
            self.window.makeFirstResponder(Some(first));
            *self.fields.borrow_mut() = Some([site, username, password]);
            return;
        }
        let Some(entry) = entry else {
            let empty = ui::label(
                match entries.is_empty() {
                    true => "No saved passwords yet.",
                    false => "Choose a login on the left.",
                },
                15.0,
                mtm,
            );
            empty.setTextColor(Some(&NSColor::secondaryLabelColor()));
            empty.setFrame(rect(PADDING, PADDING + 8.0, inner, 20.0));
            self.detail.addSubview(&empty);
            return;
        };
        let heading = ui::label(&entry.login.host, 26.0, mtm);
        heading.setFont(Some(&ui::display_font(26.0, 0.23)));
        heading.setFrame(rect(PADDING, PADDING, inner, 34.0));
        self.detail.addSubview(&heading);
        button(
            "Open Site",
            PADDING - 6.0,
            PADDING + 38.0,
            100.0,
            |manager| {
                let Some(login) = manager.selected.borrow().clone() else {
                    return;
                };
                defer(move |app| {
                    let window = match app.front_window() {
                        Some(window) => window,
                        None => app.open_window(Default::default()),
                    };
                    window.open_new(app, &format!("https://{}/", login.host));
                    window.ns.makeKeyAndOrderFront(None);
                });
            },
        );
        let mut top = PADDING + 84.0;
        let mut warnings = Vec::new();
        if entry.is_reused {
            warnings.push(
                "This password is also saved for another site. If that site leaks it, this \
                 account is open too: change it on the site, then here.",
            );
        }
        if entry.is_weak {
            warnings.push("This password is easy to guess. Change it on the site, then here.");
        }
        for warning in warnings {
            let label = NSTextField::wrappingLabelWithString(&ui::string(warning), mtm);
            label.setFont(Some(&ui::font(12.0, 0.0)));
            label.setTextColor(Some(&NSColor::systemOrangeColor()));
            let height = label.sizeThatFits(NSSize::new(inner, 200.0)).height;
            label.setFrame(rect(PADDING, top, inner, height));
            self.detail.addSubview(&label);
            top += height + 10.0;
        }
        top += 10.0;
        let value = |text: &str, top: f64, selectable: bool| {
            let label = ui::label(text, 15.0, mtm);
            label.setSelectable(selectable);
            label.setFrame(rect(PADDING, top, inner - 200.0, 22.0));
            self.detail.addSubview(&label);
        };
        caption("Username", top);
        value(
            match entry.login.username.as_str() {
                "" => "No username",
                username => username,
            },
            top + 20.0,
            true,
        );
        if !entry.login.username.is_empty() {
            button(
                "Copy",
                PADDING + inner - 90.0,
                top + 14.0,
                90.0,
                |manager| {
                    if let Some(login) = manager.selected.borrow().as_ref() {
                        ui::copy_text(&login.username);
                    }
                },
            );
        }
        top += 64.0;
        caption("Password", top);
        let Some(password) = &entry.password else {
            let is_locked = self.locked.borrow().contains(&entry.login);
            let label = NSTextField::wrappingLabelWithString(
                &ui::string(match is_locked {
                    true => {
                        "An earlier version of T-Shirt saved this password in your keychain, \
                         which keeps it from this version until you unlock it."
                    },
                    false => "T-Shirt could not read this password.",
                }),
                mtm,
            );
            label.setFont(Some(&ui::font(13.0, 0.0)));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            let height = label.sizeThatFits(NSSize::new(inner - 110.0, 200.0)).height;
            label.setFrame(rect(PADDING, top + 20.0, inner - 110.0, height));
            self.detail.addSubview(&label);
            if is_locked {
                button(
                    "Unlock…",
                    PADDING + inner - 90.0,
                    top + 14.0,
                    90.0,
                    Manager::ask_to_unlock,
                );
            }
            top += 44.0 + height.max(30.0);
            button("Edit", PADDING - 6.0, top, 90.0, |manager| {
                manager.mode.set(Mode::Editing);
                manager.show_detail();
            });
            button("Delete", PADDING + 88.0, top, 90.0, Manager::confirm_delete);
            return;
        };
        let shown = match self.is_revealed.get() {
            true => password.clone(),
            false => "•".repeat(password.chars().count().clamp(8, 16)),
        };
        value(&shown, top + 20.0, self.is_revealed.get());
        let reveal = match self.is_revealed.get() {
            true => "Hide",
            false => "Show",
        };
        button(
            reveal,
            PADDING + inner - 180.0,
            top + 14.0,
            90.0,
            |manager| {
                manager.is_revealed.set(!manager.is_revealed.get());
                manager.show_detail();
            },
        );
        button(
            "Copy",
            PADDING + inner - 90.0,
            top + 14.0,
            90.0,
            |manager| {
                let password = manager.selected_password();
                if let Some(password) = password {
                    ui::copy_secret(&password);
                }
            },
        );
        top += 50.0;
        let note = ui::label(
            "Copied passwords leave the clipboard after a minute.",
            11.0,
            mtm,
        );
        note.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        note.setFrame(rect(PADDING, top, inner, 14.0));
        self.detail.addSubview(&note);
        top += 40.0;
        button("Edit", PADDING - 6.0, top, 90.0, |manager| {
            manager.mode.set(Mode::Editing);
            manager.show_detail();
        });
        button("Delete", PADDING + 88.0, top, 90.0, Manager::confirm_delete);
    }

    fn selected_password(&self) -> Option<String> {
        let selected = self.selected.borrow().clone()?;
        self.entries
            .borrow()
            .iter()
            .find(|entry| entry.login == selected)
            .and_then(|entry| entry.password.clone())
    }

    /// Ask for the password of the login keychain, to move the passwords that an earlier
    /// version left in it.
    fn ask_to_unlock(&self) {
        let count = self.locked.borrow().len();
        if count == 0 {
            return;
        }
        let mtm = self.window.mtm();
        let field = NSSecureTextField::new(mtm);
        field.setFrame(rect(0.0, 0.0, 260.0, 24.0));
        field.setPlaceholderString(Some(ns_string!("Mac login password")));
        let title = match count {
            1 => "1 password is locked in your keychain".to_owned(),
            count => format!("{count} passwords are locked in your keychain"),
        };
        let accessory: &NSView = &field;
        let entered = field.clone();
        ui::alert(
            Some(&self.window),
            &title,
            "Earlier versions of T-Shirt saved each password in your keychain, which only lets \
             the version that saved it read it. Enter the password you log in to this Mac with, \
             once, and T-Shirt moves them where every later version can read them without \
             asking. It is not kept.",
            &["Unlock", "Not Now"],
            Some(accessory),
            mtm,
            move |button| {
                let password = entered.stringValue().to_string();
                entered.setStringValue(ns_string!(""));
                if button != 0 || password.is_empty() {
                    return;
                }
                let Some(manager) = manager() else {
                    return;
                };
                let locked = manager.locked.borrow().clone();
                manager
                    .window
                    .setTitle(ns_string!("Passwords — Unlocking…"));
                crate::passwords::unlock_keychain(locked, password, |app, result| {
                    let Some(manager) = self::manager() else {
                        return;
                    };
                    manager.window.setTitle(ns_string!("Passwords"));
                    manager.load(app);
                    manager.show_list();
                    manager.show_detail();
                    let (title, message) = match result {
                        Ok(0) => return,
                        Ok(left) => (
                            "Some passwords are still locked".to_owned(),
                            format!(
                                "The keychain kept {left} of them. They stay saved, and you can \
                                 try again from one of them."
                            ),
                        ),
                        Err(error) => ("The passwords were not unlocked".to_owned(), error),
                    };
                    ui::alert(
                        Some(&manager.window),
                        &title,
                        &message,
                        &["OK"],
                        None,
                        app.mtm,
                        |_| {},
                    );
                });
            },
        );
    }

    fn save(&self) {
        let Some([site, username, password]) = self.fields.borrow().clone() else {
            return;
        };
        let site = site.stringValue().to_string();
        let username = username.stringValue().to_string().trim().to_owned();
        let password = password.stringValue().to_string();
        let old = match self.mode.get() {
            Mode::Editing => self.selected.borrow().clone(),
            _ => None,
        };
        let host = match &old {
            Some(old) => Some(old.host.clone()),
            None => host_of(&site),
        };
        let Some(host) = host else {
            self.problem("Enter the address of the site, such as example.com.");
            return;
        };
        if password.is_empty() {
            self.problem("Enter the password.");
            return;
        }
        defer(move |app| {
            if let Err(error) = crate::passwords::keep(app, &host, &username, &password) {
                if let Some(manager) = manager() {
                    manager.problem(&format!("T-Shirt could not keep it: {error}"));
                }
                return;
            }
            let new = SavedLogin { host, username };
            if let Some(old) = old.filter(|old| *old != new) {
                crate::passwords::forget(app, &old);
            }
            if let Some(manager) = manager() {
                manager.select(new);
            }
        });
    }

    fn problem(&self, message: &str) {
        ui::alert(
            Some(&self.window),
            "The login was not saved",
            message,
            &["OK"],
            None,
            self.window.mtm(),
            |_| {},
        );
    }

    fn confirm_delete(&self) {
        let Some(login) = self.selected.borrow().clone() else {
            return;
        };
        let who = match login.username.as_str() {
            "" => String::new(),
            username => format!(" for {username}"),
        };
        ui::alert(
            Some(&self.window),
            &format!("Delete the password{who} on {}?", login.host),
            "Its password is deleted from this Mac too.",
            &["Delete", "Cancel"],
            None,
            self.window.mtm(),
            move |button| {
                if button == 0 {
                    let login = login.clone();
                    defer(move |app| crate::passwords::forget(app, &login));
                }
            },
        );
    }
}

/// The host of what was typed as a site, with or without its scheme.
fn host_of(site: &str) -> Option<String> {
    let site = site.trim();
    let address = match site.contains("://") {
        true => site.to_owned(),
        false => format!("https://{site}"),
    };
    let host = url::Url::parse(&address)
        .ok()?
        .host_str()?
        .to_ascii_lowercase();
    (!host.is_empty() && host.contains('.') || host == "localhost").then_some(host)
}

/// What the window shows, for automation: the rows, then the chosen login.
#[cfg(feature = "automation")]
pub fn describe() -> String {
    let Some(manager) = manager() else {
        return "closed".to_owned();
    };
    let entries = manager.entries.borrow();
    let rows: Vec<String> = manager
        .visible()
        .iter()
        .map(|login| {
            let entry = entries.iter().find(|entry| entry.login == *login);
            let flags = entry.map_or(String::new(), |entry| {
                format!(
                    "{}{}{}",
                    if entry.is_weak { " weak" } else { "" },
                    if entry.is_reused { " reused" } else { "" },
                    if entry.password.is_none() {
                        " locked"
                    } else {
                        ""
                    }
                )
            });
            format!("{}|{}{flags}", login.host, login.username)
        })
        .collect();
    let selected = manager
        .selected
        .borrow()
        .as_ref()
        .map_or("-".to_owned(), |login| {
            format!("{}|{}", login.host, login.username)
        });
    format!(
        "rows=[{}] selected={selected} mode={:?} revealed={}",
        rows.join(", "),
        manager.mode.get(),
        manager.is_revealed.get()
    )
}

/// Search, for automation.
#[cfg(feature = "automation")]
pub fn search_for_test(text: &str) {
    if let Some(manager) = manager() {
        manager.search.setStringValue(&ui::string(text));
        manager.follow_search();
    }
}

/// Choose a row of the list, for automation.
#[cfg(feature = "automation")]
pub fn select_for_test(index: usize) {
    if let Some(manager) = manager() &&
        let Some(login) = manager.visible().get(index).cloned()
    {
        manager.select(login);
    }
}

/// Show the chosen password, for automation.
#[cfg(feature = "automation")]
pub fn reveal_for_test() {
    if let Some(manager) = manager() {
        manager.is_revealed.set(true);
        manager.show_detail();
    }
}

/// The window, for automation.
#[cfg(feature = "automation")]
pub fn window_for_test() -> Option<Retained<NSWindow>> {
    manager().map(|manager| manager.window.clone())
}

/// Close the window, for automation.
#[cfg(feature = "automation")]
pub fn close_for_test() {
    if let Some(manager) = manager() {
        manager.window.close();
    }
}

#[cfg(test)]
mod tests {
    use super::host_of;

    #[test]
    fn reads_the_host_of_a_typed_site() {
        assert_eq!(host_of("example.com").as_deref(), Some("example.com"));
        assert_eq!(
            host_of(" https://Mail.Example.com/inbox ").as_deref(),
            Some("mail.example.com")
        );
        assert_eq!(host_of("").as_deref(), None);
        assert_eq!(host_of("nothing").as_deref(), None);
    }
}
