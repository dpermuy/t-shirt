/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The page of saved passwords: a list to search on the left, the chosen login on the right.
//! It only opens once the person at the Mac proved they own it, every time, and forgets the
//! passwords that it read when it closes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use linktree::vault::{EARLIER_KEPT_FOR, EarlierLogin};
use linktree::logins::{SavedLogin, is_weak, reused};
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBox, NSBoxType, NSColor, NSScrollView, NSSearchField, NSSecureTextField,
    NSTextField, NSView, NSWindow,
};
use objc2_foundation::{NSSize, ns_string};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;
use crate::window::tools::{self, Tool, ToolKind};

/// The width of the list when there is room.
const LIST_WIDTH: f64 = 330.0;
/// In a page narrower than this, the login shows below the list instead of beside it.
const BESIDE: f64 = 560.0;
/// With less width than this, buttons go below what they are about.
const ROOM_FOR_BUTTONS: f64 = 330.0;
/// Where the list begins, in line with the title of the page.
const MARGIN: f64 = 32.0;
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
    /// What it was before another Mac changed it, the latest first.
    earlier: Vec<EarlierLogin>,
    /// Another Mac deleted it, and only what it was is left.
    is_deleted: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Viewing,
    Editing,
    Adding,
}

struct Manager {
    /// The browser window whose page area shows the passwords.
    window: Retained<NSWindow>,
    search: Retained<NSSearchField>,
    list: Retained<LayoutView>,
    list_width: Cell<f64>,
    detail: Retained<LayoutView>,
    count: Retained<NSTextField>,
    entries: RefCell<Vec<Entry>>,
    /// Why the passwords could not be read, if so.
    error: RefCell<Option<String>>,
    /// The logins whose passwords an earlier version left in the keychain, which this build may
    /// not read yet.
    missing: RefCell<Vec<SavedLogin>>,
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

/// The page of passwords was closed: forget them.
pub fn closed() {
    MANAGER.with(|manager| manager.borrow_mut().take());
}

/// Open the page of saved passwords, once the person at the Mac proves they own it.
pub fn show(app: &App) {
    if let Some(manager) = manager() {
        manager.window.makeKeyAndOrderFront(None);
        if app.front_window().is_some_and(|window| std::ptr::eq(&*window.ns, &*manager.window)) {
            return;
        }
    }
    if IS_ASKING.replace(true) {
        return;
    }
    crate::auth::authenticate("show your saved passwords", |is_owner| {
        IS_ASKING.set(false);
        if is_owner {
            crate::passwords::ask_again();
            defer(|app| tools::show(app, ToolKind::Passwords, open));
        }
    });
}

/// Read the passwords again, if the page is open, after they changed.
pub fn refresh(app: &App) {
    if let Some(manager) = manager() {
        manager.load(app);
        manager.show_list();
        // A sync can come at any time, and nothing that is being typed may get lost.
        if manager.mode.get() == Mode::Viewing {
            manager.show_detail();
        }
    }
}

fn open(app: &App, browser: &Rc<BrowserWindow>) -> Tool {
    let mtm = app.mtm;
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
    count.setTextColor(Some(&crate::theme::secondary()));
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
    line.setFillColor(&crate::theme::separator());
    let detail = LayoutView::new(mtm);
    let detail_scroll = NSScrollView::new(mtm);
    detail_scroll.setHasVerticalScroller(true);
    detail_scroll.setAutohidesScrollers(true);
    detail_scroll.setDrawsBackground(false);
    detail_scroll.setDocumentView(Some(&detail));
    // What the login shows follows its width, except while something is typed into it.
    let shown_width = Cell::new(0.0);
    detail.set_layout(move |detail| {
        let width = detail.frame().size.width;
        if shown_width.replace(width) != width &&
            let Some(manager) = manager() &&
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
        &detail_scroll,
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
            let is_beside = width >= BESIDE;
            let (list_width, bottom) = match is_beside {
                true => ((width * 0.42).round().min(LIST_WIDTH), height),
                false => (width, (height * 0.42).round().max(150.0)),
            };
            search.setFrame(rect(MARGIN, 12.0, list_width - 2.0 * MARGIN, 28.0));
            scroll.setFrame(rect(0.0, 50.0, list_width, (bottom - 50.0 - 44.0).max(0.0)));
            add.setFrame(rect(MARGIN, bottom - 40.0, 96.0, 28.0));
            import.setFrame(rect(MARGIN + 100.0, bottom - 40.0, 78.0, 28.0));
            let room = list_width - 2.0 * MARGIN - 188.0;
            count.setHidden(room < 70.0);
            count.setFrame(rect(MARGIN + 188.0, bottom - 34.0, room.max(0.0), 16.0));
            count.setAlignment(objc2_app_kit::NSTextAlignment::Right);
            let place = match is_beside {
                true => {
                    line.setFrame(rect(list_width, 0.0, 1.0, height));
                    rect(list_width + 1.0, 0.0, width - list_width - 1.0, height)
                },
                false => {
                    line.setFrame(rect(0.0, bottom, width, 1.0));
                    rect(0.0, bottom + 1.0, width, (height - bottom - 1.0).max(0.0))
                },
            };
            detail_scroll.setFrame(place);
            detail.setFrameSize(NSSize::new(place.size.width, detail.frame().size.height));
            if let Some(manager) = manager() &&
                manager.list_width.replace(list_width) != list_width
            {
                manager.show_list();
            }
        });
    }

    let manager = Rc::new(Manager {
        window: browser.ns.clone(),
        search,
        list,
        list_width: Cell::new(LIST_WIDTH),
        detail,
        count,
        entries: RefCell::default(),
        error: RefCell::default(),
        missing: RefCell::default(),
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
    if !manager.missing.borrow().is_empty() {
        defer(|_| {
            if let Some(manager) = self::manager() {
                manager.ask_to_import();
            }
        });
    }
    Tool {
        body: content,
        column: None,
        focus: Some(Retained::into_super(Retained::into_super(Retained::into_super(
            manager.search.clone(),
        )))),
    }
}

impl Manager {
    fn load(&self, app: &App) {
        let (logins, missing, mut earlier) = match crate::passwords::all_with_passwords(app) {
            Ok((logins, earlier)) => {
                let missing = logins
                    .iter()
                    .filter(|(_, password)| password.is_none())
                    .map(|(login, _)| login.clone())
                    .collect();
                *self.error.borrow_mut() = None;
                (logins, missing, earlier)
            },
            Err(error) => {
                log::warn!("Could not read the saved passwords: {error}");
                *self.error.borrow_mut() = Some(error);
                Default::default()
            },
        };
        earlier.sort_by_key(|earlier| std::cmp::Reverse(earlier.time));
        *self.missing.borrow_mut() = missing;
        let known: Vec<(&SavedLogin, &str)> = logins
            .iter()
            .filter_map(|(login, password)| Some((login, password.as_deref()?)))
            .collect();
        let mut reused = reused(&known).into_iter();
        let mut entries: Vec<Entry> = logins
            .iter()
            .map(|(login, password)| Entry {
                login: login.clone(),
                password: password.clone(),
                is_weak: password.as_deref().is_some_and(is_weak),
                is_reused: password.is_some() && reused.next().unwrap_or(false),
                earlier: Vec::new(),
                is_deleted: false,
            })
            .collect();
        for earlier in earlier {
            let login = SavedLogin {
                host: earlier.login.host.clone(),
                username: earlier.login.username.clone(),
            };
            match entries.iter_mut().find(|entry| entry.login == login) {
                Some(entry) => entry.earlier.push(earlier),
                None => entries.push(Entry {
                    login,
                    password: None,
                    is_weak: false,
                    is_reused: false,
                    earlier: vec![earlier],
                    is_deleted: true,
                }),
            }
        }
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
        let list_width = self.list_width.get();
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
                fill.setCornerRadius(ui::ROW_RADIUS);
                fill.setFillColor(&crate::theme::selection());
                fill.setFrame(rect(
                    MARGIN - 12.0,
                    top + 2.0,
                    list_width - 2.0 * (MARGIN - 12.0),
                    ROW_HEIGHT - 4.0,
                ));
                self.list.addSubview(&fill);
            }
            let host = ui::label(&login.host, 13.0, mtm);
            host.setFont(Some(&ui::bold_font(13.0)));
            host.setFrame(rect(MARGIN, top + 8.0, list_width - 2.0 * MARGIN - 20.0, 18.0));
            self.list.addSubview(&host);
            let username = match login.username.as_str() {
                _ if entry.is_deleted => "Deleted on another Mac",
                "" => "No username",
                username => username,
            };
            let username = ui::label(username, 12.0, mtm);
            username.setTextColor(Some(&crate::theme::secondary()));
            username.setFrame(rect(
                MARGIN,
                top + 27.0,
                list_width - 2.0 * MARGIN - 20.0,
                16.0,
            ));
            self.list.addSubview(&username);
            if entry.is_weak || entry.is_reused {
                let warning = ui::label("!", 13.0, mtm);
                warning.setFont(Some(&ui::bold_font(13.0)));
                warning.setTextColor(Some(&NSColor::systemOrangeColor()));
                warning.setFrame(rect(list_width - 36.0, top + 17.0, 14.0, 18.0));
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
            button.setFrame(rect(0.0, top, list_width, ROW_HEIGHT));
            self.list.addSubview(&button);
        }
        let height = (visible.len() as f64 * ROW_HEIGHT).max(10.0);
        self.list.setFrame(rect(0.0, 0.0, list_width, height));
        let total = entries.iter().filter(|entry| !entry.is_deleted).count();
        let shown = visible
            .iter()
            .filter(|login| entries.iter().any(|e| e.login == **login && !e.is_deleted))
            .count();
        self.count
            .setStringValue(&ui::string(&match (shown, total) {
                (_, 1) => "1 login".to_owned(),
                (shown, total) if shown == total => format!("{total} logins"),
                (shown, total) => format!("{shown} of {total}"),
            }));
    }

    /// Show the chosen login, or the fields for one, as tall as that needs.
    fn show_detail(&self) {
        let height = self.fill_detail() + PADDING;
        let width = self.detail.frame().size.width;
        self.detail.setFrameSize(NSSize::new(width, height));
    }

    /// Returns where what it shows ends.
    fn fill_detail(&self) -> f64 {
        let mtm = self.window.mtm();
        for view in self.detail.subviews().iter() {
            view.removeFromSuperview();
        }
        *self.fields.borrow_mut() = None;
        let width = self.detail.frame().size.width.max(200.0);
        let inner = width - 2.0 * PADDING;
        let is_tight = inner < ROOM_FOR_BUTTONS;
        let small = ((inner - 8.0) / 2.0).min(90.0);
        let mode = self.mode.get();
        let entries = self.entries.borrow();
        let entry = self
            .selected
            .borrow()
            .as_ref()
            .and_then(|selected| entries.iter().find(|entry| entry.login == *selected));
        let caption = |text: &str, top: f64| {
            let label = ui::label(text, 12.0, mtm);
            label.setTextColor(Some(&crate::theme::secondary()));
            label.setFrame(rect(PADDING, top, inner, 18.0));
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
            button("Save", PADDING, top, small, Manager::save);
            button("Cancel", PADDING + small + 8.0, top, small, |manager| {
                manager.mode.set(Mode::Viewing);
                manager.show_detail();
            });
            let first = match mode {
                Mode::Adding => &site,
                _ => &password,
            };
            self.window.makeFirstResponder(Some(first));
            *self.fields.borrow_mut() = Some([site, username, password]);
            return top + 30.0;
        }
        let Some(entry) = entry else {
            let error = self.error.borrow();
            let text = match &*error {
                Some(error) => error.as_str(),
                None if entries.is_empty() => "No saved passwords yet.",
                None => "Choose a login.",
            };
            let empty = NSTextField::wrappingLabelWithString(&ui::string(text), mtm);
            empty.setFont(Some(&ui::font(15.0, 0.0)));
            empty.setSelectable(false);
            empty.setTextColor(Some(&crate::theme::secondary()));
            let height = empty.sizeThatFits(NSSize::new(inner, 1000.0)).height;
            empty.setFrame(rect(PADDING, PADDING + 8.0, inner, height));
            self.detail.addSubview(&empty);
            return PADDING + 8.0 + height;
        };
        let heading = ui::label(&entry.login.host, 26.0, mtm);
        heading.setFont(Some(&ui::display_font(26.0, 0.23)));
        heading.setFrame(rect(PADDING, PADDING, inner, 34.0));
        self.detail.addSubview(&heading);
        button(
            "Open Site",
            PADDING,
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
            let height = label.sizeThatFits(NSSize::new(inner, 1000.0)).height;
            label.setFrame(rect(PADDING, top, inner, height));
            self.detail.addSubview(&label);
            top += height + 10.0;
        }
        top += 10.0;
        let value = |text: &str, top: f64, selectable: bool| {
            let label = ui::label(text, 15.0, mtm);
            label.setSelectable(selectable);
            let width = match is_tight {
                true => inner,
                false => inner - 200.0,
            };
            label.setFrame(rect(PADDING, top, width, 22.0));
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
        // Where the last button of a line goes, and how far below the caption.
        let (last, below) = match is_tight {
            true => (PADDING, 46.0),
            false => (PADDING + inner - 90.0, 14.0),
        };
        if !entry.login.username.is_empty() {
            button(
                "Copy",
                last,
                top + below,
                small,
                |manager| {
                    if let Some(login) = manager.selected.borrow().as_ref() {
                        ui::copy_text(&login.username);
                    }
                },
            );
            if is_tight {
                top += 34.0;
            }
        }
        top += 64.0;
        if entry.is_deleted {
            let time = entry.earlier.first().map_or(0, |earlier| earlier.time);
            let note = NSTextField::wrappingLabelWithString(
                &ui::string(&format!(
                    "Another Mac deleted this login. T-Shirt keeps it here until {}, in case that \
                     was a mistake.",
                    crate::sync_settings::date(time + EARLIER_KEPT_FOR)
                )),
                mtm,
            );
            note.setFont(Some(&ui::font(13.0, 0.0)));
            note.setSelectable(false);
            note.setTextColor(Some(&crate::theme::secondary()));
            let height = note.sizeThatFits(NSSize::new(inner, 1000.0)).height;
            note.setFrame(rect(PADDING, top, inner, height));
            self.detail.addSubview(&note);
            top += height + 18.0;
            button("Restore", PADDING, top, small, Manager::use_earlier);
            button("Delete", PADDING + small + 8.0, top, small, Manager::confirm_delete);
            return top + 30.0;
        }
        caption("Password", top);
        let Some(password) = &entry.password else {
            let is_missing = self.missing.borrow().contains(&entry.login);
            let label = NSTextField::wrappingLabelWithString(
                &ui::string(match is_missing {
                    true => {
                        "An earlier version of T-Shirt saved this password where this version \
                         cannot read it. Import your passwords again, or edit this login."
                    },
                    false => "T-Shirt could not read this password.",
                }),
                mtm,
            );
            label.setFont(Some(&ui::font(13.0, 0.0)));
            label.setTextColor(Some(&crate::theme::secondary()));
            let width = match is_tight {
                true => inner,
                false => inner - 110.0,
            };
            let height = label.sizeThatFits(NSSize::new(width, 1000.0)).height;
            label.setFrame(rect(PADDING, top + 20.0, width, height));
            self.detail.addSubview(&label);
            if is_missing {
                let below = match is_tight {
                    true => height + 28.0,
                    false => below,
                };
                button("Import…", last, top + below, small, Manager::import);
                if is_tight {
                    top += 34.0;
                }
            }
            top += 44.0 + height.max(30.0);
            button("Edit", PADDING, top, small, |manager| {
                manager.mode.set(Mode::Editing);
                manager.show_detail();
            });
            button("Delete", PADDING + small + 8.0, top, small, Manager::confirm_delete);
            return top + 30.0;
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
            match is_tight {
                true => PADDING,
                false => last - 98.0,
            },
            top + below,
            small,
            |manager| {
                manager.is_revealed.set(!manager.is_revealed.get());
                manager.show_detail();
            },
        );
        button(
            "Copy",
            match is_tight {
                true => PADDING + small + 8.0,
                false => last,
            },
            top + below,
            small,
            |manager| {
                let password = manager.selected_password();
                if let Some(password) = password {
                    ui::copy_secret(&password);
                }
            },
        );
        top += below + 36.0;
        let note = NSTextField::wrappingLabelWithString(
            ns_string!("Copied passwords leave the clipboard after a minute."),
            mtm,
        );
        note.setFont(Some(&ui::font(11.0, 0.0)));
        note.setSelectable(false);
        note.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        let height = note.sizeThatFits(NSSize::new(inner, 1000.0)).height;
        note.setFrame(rect(PADDING, top, inner, height));
        self.detail.addSubview(&note);
        top += height + 26.0;
        if let Some(earlier) = entry.earlier.first() {
            caption("Before another Mac changed it", top);
            let shown = match self.is_revealed.get() {
                true => earlier.login.password.clone(),
                false => "•".repeat(earlier.login.password.chars().count().clamp(8, 16)),
            };
            value(&shown, top + 20.0, self.is_revealed.get());
            let title = match is_tight {
                true => "Use It",
                false => "Use Again",
            };
            button(title, last, top + below, small, Manager::use_earlier);
            top += below + 50.0;
        }
        button("Edit", PADDING, top, small, |manager| {
            manager.mode.set(Mode::Editing);
            manager.show_detail();
        });
        button("Delete", PADDING + small + 8.0, top, small, Manager::confirm_delete);
        top + 30.0
    }

    /// Go back to what the chosen login was before another Mac changed or deleted it.
    fn use_earlier(&self) {
        let selected = self.selected.borrow().clone();
        let earlier = self
            .entries
            .borrow()
            .iter()
            .find(|entry| Some(&entry.login) == selected.as_ref())
            .and_then(|entry| entry.earlier.first().cloned());
        let Some(earlier) = earlier else {
            return;
        };
        defer(move |app| {
            if let Err(error) = crate::passwords::restore(app, earlier.login) &&
                let Some(manager) = manager()
            {
                manager.problem(&error);
            }
        });
    }

    fn selected_password(&self) -> Option<String> {
        let selected = self.selected.borrow().clone()?;
        self.entries
            .borrow()
            .iter()
            .find(|entry| entry.login == selected)
            .and_then(|entry| entry.password.clone())
    }

    /// Choose a file of exported passwords to keep.
    fn import(&self) {
        crate::settings::import_passwords(&self.window);
    }

    /// Offer to replace the passwords that an earlier version saved where this one cannot
    /// read them.
    fn ask_to_import(&self) {
        let count = self.missing.borrow().len();
        if count == 0 {
            return;
        }
        let title = match count {
            1 => "1 password needs importing again".to_owned(),
            count => format!("{count} passwords need importing again"),
        };
        ui::alert(
            Some(&self.window),
            &title,
            "Earlier versions of T-Shirt saved passwords in your keychain, where this version \
             cannot read them without asking for each one. Import the file you exported your \
             passwords to, and T-Shirt keeps them where every later version can read them. \
             Remove Them deletes the old copies of the passwords that are not imported.",
            &["Import…", "Not Now", "Remove Them"],
            None,
            self.window.mtm(),
            |button| {
                let Some(manager) = manager() else {
                    return;
                };
                match button {
                    0 => manager.import(),
                    2 => manager.confirm_remove_missing(),
                    _ => {},
                }
            },
        );
    }

    fn confirm_remove_missing(&self) {
        let count = self.missing.borrow().len();
        ui::alert(
            Some(&self.window),
            &match count {
                1 => "Remove the password T-Shirt cannot read?".to_owned(),
                count => format!("Remove {count} passwords T-Shirt cannot read?"),
            },
            "Their logins and the copies an earlier version saved in your keychain are deleted. \
             Import them first if you still need them.",
            &["Remove", "Cancel"],
            None,
            self.window.mtm(),
            |button| {
                if button != 0 {
                    return;
                }
                defer(|app| {
                    let missing = match manager() {
                        Some(manager) => manager.missing.borrow().clone(),
                        None => return,
                    };
                    crate::passwords::forget_all(app, &missing);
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
            match App::get().is_some_and(|app| crate::sync::choices(&app).passwords) {
                true => "It is also deleted on your other Macs that sync passwords.",
                false => "Its password is deleted from this Mac too.",
            },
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
                    "{}{}{}{}",
                    match (entry.is_deleted, entry.earlier.is_empty()) {
                        (true, _) => " deleted",
                        (false, false) => " changed",
                        (false, true) => "",
                    },
                    if entry.is_weak { " weak" } else { "" },
                    if entry.is_reused { " reused" } else { "" },
                    if entry.password.is_none() && !entry.is_deleted {
                        " missing"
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
        let window = manager.window.clone();
        defer(move |app| {
            if let Some(window) = app.window_for(&window) {
                window.close_tool(app);
            }
        });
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
