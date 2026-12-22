/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The settings window.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use linktree::theme::{CUSTOM_THEME, Colors, CustomTheme, DEFAULT_THEME, Rgb, THEMES};
use linktree::{Command, SEARCH_ENGINES, Shortcut, Shortcuts};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSButtonType, NSColor, NSColorWell,
    NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags, NSImage, NSPopUpButton,
    NSScrollView, NSTabView, NSTabViewItem, NSTextDelegate, NSTextView, NSTextViewDelegate,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSObject, NSRect, NSSize, ns_string};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};

const WIDTH: f64 = 600.0;
/// The width of what a tab shows: the tab view leaves a margin on both sides.
const INNER: f64 = WIDTH - 24.0 - 20.0;
const LEFT: f64 = 24.0;
const ROW: f64 = 30.0;

thread_local! {
    /// Set while the user is choosing a new shortcut.
    static RECORDING: RefCell<Option<Recording>> = const { RefCell::new(None) };
}

struct Recording {
    command: Command,
    button: Retained<NSButton>,
    monitor: Retained<AnyObject>,
}

/// The lists of sites that the settings window edits.
#[derive(Clone, Copy)]
enum SiteList {
    Links,
    AdBlockerOff,
    NeverSavePasswords,
}

thread_local! {
    /// What the Extensions tab says about the filter lists, to update it when they change.
    static FILTER_STATUS: RefCell<Option<Retained<objc2_app_kit::NSTextField>>> =
        const { RefCell::new(None) };
}

define_class!(
    /// Saves the lists of sites when they change.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSSettingsController"]
    #[ivars = (Retained<NSTextView>, SiteList)]
    struct SettingsController;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for SettingsController {}

    // SAFETY: The method has the right signature.
    unsafe impl NSTextDelegate for SettingsController {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _: &NSNotification) {
            let (text, list) = self.ivars();
            let list = *list;
            let sites: Vec<_> = text
                .string()
                .to_string()
                .lines()
                .map(|line| line.trim().to_owned())
                .filter(|line| !line.is_empty())
                .collect();
            defer(move |app| {
                app.change_settings(|settings| match list {
                    SiteList::Links => settings.excluded_sites = sites,
                    SiteList::AdBlockerOff => settings.ad_blocker_off_sites = sites,
                    SiteList::NeverSavePasswords => settings.never_save_passwords = sites,
                })
            });
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSTextViewDelegate for SettingsController {}
);

/// Show the settings at the Extensions tab.
pub fn show_extensions(app: &App) {
    show(app);
    if let Some(window) = app
        .panels
        .borrow()
        .iter()
        .find(|(name, _)| *name == "settings")
        .map(|(_, window)| window.clone()) &&
        let Some(tabs) = window
            .contentView()
            .and_then(|view| view.subviews().firstObject())
            .and_then(|view| view.downcast::<NSTabView>().ok())
    {
        tabs.selectTabViewItemAtIndex(EXTENSIONS as isize);
    }
}

/// Show the saved passwords again, if the settings are open.
pub fn refresh_passwords(app: &App) {
    let is_open = app
        .panels
        .borrow()
        .iter()
        .any(|(name, _)| *name == "settings");
    if is_open {
        rebuild(app, PASSWORDS);
    }
}

/// Show what is new about the filter lists, if the settings are open.
pub fn refresh_extensions(_: &App) {
    FILTER_STATUS.with_borrow(|status| {
        if let Some(status) = status {
            status.setStringValue(&ui::string(&crate::ad_blocker::status()));
        }
    });
}

pub fn show(app: &App) {
    app.show_panel_window("settings", || create(app, GENERAL));
}

/// The tabs of the window, in order.
const GENERAL: usize = 0;
const EXTENSIONS: usize = 3;
const PASSWORDS: usize = 4;
const SHORTCUTS: usize = 5;

/// The height of what each tab shows.
const HEIGHT: f64 = 440.0;

fn create(app: &App, tab: usize) -> Retained<NSWindow> {
    let mtm = app.mtm;
    let settings = app.settings();
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
    // SAFETY: The window is not released when it closes.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, WIDTH, HEIGHT + 60.0),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(ns_string!("Settings"));

    let text = |view: &LayoutView, text: &str, top: f64| {
        let label = ui::label(text, 12.0, mtm);
        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label.setFrame(rect(LEFT, top, INNER - 2.0 * LEFT, 16.0));
        view.addSubview(&label);
    };
    let name = |view: &LayoutView, text: &str, top: f64| {
        let label = ui::label(text, 13.0, mtm);
        label.setFrame(rect(LEFT, top, INNER - 2.0 * LEFT, 18.0));
        view.addSubview(&label);
    };

    // General
    let general = LayoutView::new(mtm);
    let mut top = 20.0;
    name(&general, "Search with", top + 4.0);
    let engines = NSPopUpButton::new(mtm);
    for engine in SEARCH_ENGINES {
        engines.addItemWithTitle(&ui::string(engine.name));
    }
    engines.selectItemWithTitle(&ui::string(&settings.search_engine));
    ui::on_action(&engines, |sender| {
        let title = sender
            .downcast_ref::<NSPopUpButton>()
            .and_then(|button| button.titleOfSelectedItem());
        if let Some(title) = title {
            defer(move |app| {
                app.change_settings(|settings| settings.search_engine = title.to_string());
            });
        }
    });
    engines.setFrame(rect(INNER - LEFT - 180.0, top, 180.0, 26.0));
    general.addSubview(&engines);
    top += 34.0;

    name(&general, "Pages that stay loaded", top + 4.0);
    let awake = NSPopUpButton::new(mtm);
    for count in [2, 4, 8, 16, 32] {
        awake.addItemWithTitle(&ui::string(&count.to_string()));
    }
    awake.selectItemWithTitle(&ui::string(&settings.awake_pages.to_string()));
    ui::on_action(&awake, |sender| {
        let count = sender
            .downcast_ref::<NSPopUpButton>()
            .and_then(|button| button.titleOfSelectedItem()?.to_string().parse().ok());
        if let Some(count) = count {
            defer(move |app| {
                app.change_settings(|settings| settings.awake_pages = count);
                app.limit_awake_pages();
            });
        }
    });
    awake.setFrame(rect(INNER - LEFT - 180.0, top, 80.0, 26.0));
    general.addSubview(&awake);
    text(
        &general,
        "Other pages sleep to save memory until you select them.",
        top + 32.0,
    );
    top += 70.0;

    let title_bar = ui::text_button("Show title bar", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.show_title_bar = is_on));
    });
    title_bar.setButtonType(NSButtonType::Switch);
    if settings.show_title_bar {
        title_bar.setState(NSControlStateValueOn);
    }
    title_bar.setFrame(rect(LEFT, top, 200.0, 20.0));
    general.addSubview(&title_bar);
    top += 30.0;

    let bookmarks = ui::text_button("Show Bookmarks in the sidebar", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.show_bookmarks = is_on));
    });
    bookmarks.setButtonType(NSButtonType::Switch);
    if settings.show_bookmarks {
        bookmarks.setState(NSControlStateValueOn);
    }
    bookmarks.setFrame(rect(LEFT, top, 300.0, 20.0));
    general.addSubview(&bookmarks);
    top += 30.0;

    let visualizer = ui::text_button("Show a visualizer in the player", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.show_visualizer = is_on));
    });
    visualizer.setButtonType(NSButtonType::Switch);
    if settings.show_visualizer {
        visualizer.setState(NSControlStateValueOn);
    }
    visualizer.setFrame(rect(LEFT, top, 320.0, 20.0));
    general.addSubview(&visualizer);
    top += 44.0;

    name(&general, "New windows open", top + 4.0);
    let page = objc2_app_kit::NSTextField::new(mtm);
    page.setStringValue(&ui::string(&settings.new_window_page));
    page.setPlaceholderString(Some(&ui::string("The start page")));
    page.setFont(Some(&ui::font(13.0, 0.0)));
    if let Some(cell) = page.cell() {
        cell.setSendsActionOnEndEditing(true);
    }
    ui::on_action(&page, |sender| {
        let text = sender
            .downcast_ref::<objc2_app_kit::NSTextField>()
            .map(|field| field.stringValue().to_string())
            .unwrap_or_default();
        defer(move |app| {
            let search_engine = linktree::SearchEngine::named(&app.settings().search_engine);
            // An address as people type it, such as example.com, is kept whole.
            let address = match text.trim() {
                "" => String::new(),
                text => linktree::parse_address(text, &search_engine)
                    .map(String::from)
                    .unwrap_or_default(),
            };
            app.change_settings(|settings| settings.new_window_page = address);
        });
    });
    page.setFrame(rect(INNER - LEFT - 260.0, top, 260.0, 24.0));
    general.addSubview(&page);
    text(
        &general,
        "An address, or nothing for the start page with your bookmarks and history.",
        top + 32.0,
    );
    top += 74.0;

    name(
        &general,
        &format!("T-Shirt {}", crate::updater::version()),
        top + 4.0,
    );
    let check = ui::text_button("Check for Updates…", mtm, |_| crate::updater::check(true));
    check.setFrame(rect(INNER - LEFT - 186.0, top - 2.0, 186.0, 28.0));
    general.addSubview(&check);
    text(
        &general,
        "T-Shirt also looks for a new version every time it starts.",
        top + 32.0,
    );

    // Appearance
    let appearance = LayoutView::new(mtm);
    name(&appearance, "Theme", 24.0);
    let themes = NSPopUpButton::new(mtm);
    let names = std::iter::once(DEFAULT_THEME)
        .chain(THEMES.iter().map(|(name, _)| *name))
        .chain([CUSTOM_THEME]);
    for (index, name) in names.enumerate() {
        themes.addItemWithTitle(&ui::string(name));
        let colors = match name {
            DEFAULT_THEME => None,
            CUSTOM_THEME => Some(settings.custom_theme.colors()),
            name => Some(Colors::named(name)),
        };
        if let Some(item) = themes.itemAtIndex(index as isize) {
            item.setImage(Some(&swatch(colors.flatten(), name == CUSTOM_THEME)));
        }
    }
    let chosen = match settings.theme_colors() {
        Some(_) => settings.theme.as_str(),
        None => DEFAULT_THEME,
    };
    themes.selectItemWithTitle(&ui::string(chosen));
    themes.setFrame(rect(INNER - LEFT - 220.0, 20.0, 220.0, 26.0));
    appearance.addSubview(&themes);
    text(
        &appearance,
        "Colors the sidebar and notes. Sites keep their own colors.",
        54.0,
    );
    let wells = [(); 3].map(|()| NSColorWell::new(mtm));
    let shown = settings
        .theme_colors()
        .or_else(|| settings.custom_theme.colors());
    show_theme_colors(&wells, shown);
    for (index, (title, well)) in ["Background", "Foreground", "Accent"]
        .iter()
        .zip(&wells)
        .enumerate()
    {
        let top = 96.0 + 40.0 * index as f64;
        name(&appearance, title, top + 4.0);
        well.setFrame(rect(INNER - LEFT - 60.0, top, 60.0, 26.0));
        appearance.addSubview(well);
    }
    text(
        &appearance,
        "Changing a color makes the theme your own, as Custom.",
        96.0 + 40.0 * 3.0 + 4.0,
    );
    {
        let wells = wells.clone();
        ui::on_action(&themes, move |sender| {
            let Some(name) = sender
                .downcast_ref::<NSPopUpButton>()
                .and_then(|button| button.titleOfSelectedItem())
                .map(|name| name.to_string())
            else {
                return;
            };
            let wells = wells.clone();
            defer(move |app| {
                app.change_settings(|settings| {
                    if name == CUSTOM_THEME && settings.custom_theme.colors().is_none() {
                        let from = settings.theme_colors().or_else(|| well_colors(&wells));
                        settings.custom_theme = from.map(CustomTheme::new).unwrap_or_default();
                    }
                    settings.theme = name;
                });
                let settings = app.settings();
                show_theme_colors(
                    &wells,
                    settings
                        .theme_colors()
                        .or_else(|| settings.custom_theme.colors()),
                );
            });
        });
    }
    for well in &wells {
        let wells = wells.clone();
        let themes = themes.clone();
        ui::on_action(well, move |_| {
            let Some(colors) = well_colors(&wells) else {
                return;
            };
            themes.selectItemWithTitle(&ui::string(CUSTOM_THEME));
            if let Some(item) = themes.selectedItem() {
                item.setImage(Some(&swatch(Some(colors), true)));
            }
            defer(move |app| {
                app.change_settings(|settings| {
                    settings.theme = CUSTOM_THEME.to_owned();
                    settings.custom_theme = CustomTheme::new(colors);
                });
            });
        });
    }

    // Links
    let links = LayoutView::new(mtm);
    name(&links, "Sites that open links in the same Tee", 20.0);
    text(
        &links,
        "One per line. Use *.example.com to include everything under a site.",
        42.0,
    );
    let scroll = NSTextView::scrollableTextView(mtm);
    let sites = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("This is what the method is for");
    sites.setRichText(false);
    sites.setAutomaticTextReplacementEnabled(false);
    sites.setFont(Some(&crate::ui::font(12.0, 0.0)));
    sites.setString(&ui::string(&settings.excluded_sites.join("\n")));
    let controller = SettingsController::alloc(mtm).set_ivars((sites.clone(), SiteList::Links));
    // SAFETY: This is the right signature for `init`.
    let controller: Retained<SettingsController> = unsafe { msg_send![super(controller), init] };
    sites.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    scroll.setFrame(rect(LEFT, 66.0, INNER - 2.0 * LEFT, HEIGHT - 66.0 - 40.0));
    links.addSubview(&scroll);

    // Extensions
    let extensions = LayoutView::new(mtm);
    let heading = ui::label("Ad Blocker", 13.0, mtm);
    heading.setFont(Some(&crate::ui::bold_font(13.0)));
    heading.setFrame(rect(LEFT, 20.0, INNER - 2.0 * LEFT, 18.0));
    extensions.addSubview(&heading);
    text(
        &extensions,
        "Leaves out ads and trackers, with EasyList and EasyPrivacy.",
        42.0,
    );
    let switch = ui::text_button("Block ads and trackers", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.ad_blocker = is_on));
    });
    switch.setButtonType(NSButtonType::Switch);
    if settings.ad_blocker {
        switch.setState(NSControlStateValueOn);
    }
    switch.setFrame(rect(LEFT, 70.0, 260.0, 20.0));
    extensions.addSubview(&switch);
    let status = ui::label(&crate::ad_blocker::status(), 12.0, mtm);
    status.setTextColor(Some(&NSColor::secondaryLabelColor()));
    status.setFrame(rect(LEFT, 104.0, INNER - 2.0 * LEFT - 150.0, 16.0));
    extensions.addSubview(&status);
    FILTER_STATUS.with_borrow_mut(|cell| *cell = Some(status));
    let update = ui::text_button("Update Lists", mtm, |_| {
        defer(crate::ad_blocker::update_lists);
    });
    update.setFrame(rect(INNER - LEFT - 132.0, 98.0, 132.0, 28.0));
    extensions.addSubview(&update);
    name(&extensions, "Sites where the ad blocker is off", 146.0);
    text(
        &extensions,
        "One per line. The shield in the sidebar adds and removes them.",
        168.0,
    );
    let scroll = NSTextView::scrollableTextView(mtm);
    let off_sites = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("This is what the method is for");
    off_sites.setRichText(false);
    off_sites.setAutomaticTextReplacementEnabled(false);
    off_sites.setFont(Some(&crate::ui::font(12.0, 0.0)));
    off_sites.setString(&ui::string(&settings.ad_blocker_off_sites.join("\n")));
    let blocker_controller =
        SettingsController::alloc(mtm).set_ivars((off_sites.clone(), SiteList::AdBlockerOff));
    // SAFETY: This is the right signature for `init`.
    let blocker_controller: Retained<SettingsController> =
        unsafe { msg_send![super(blocker_controller), init] };
    off_sites.setDelegate(Some(ProtocolObject::from_ref(&*blocker_controller)));
    scroll.setFrame(rect(LEFT, 192.0, INNER - 2.0 * LEFT, HEIGHT - 192.0 - 40.0));
    extensions.addSubview(&scroll);

    // Passwords
    let passwords = LayoutView::new(mtm);
    let offer = ui::text_button("Offer to save passwords, and fill them in", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.save_passwords = is_on));
    });
    offer.setButtonType(NSButtonType::Switch);
    if settings.save_passwords {
        offer.setState(NSControlStateValueOn);
    }
    offer.setFrame(rect(LEFT, 20.0, INNER - 2.0 * LEFT, 20.0));
    passwords.addSubview(&offer);
    text(
        &passwords,
        "They are kept in your keychain, on secure sites only.",
        44.0,
    );
    name(&passwords, "Saved passwords", 76.0);
    let import = ui::text_button("Import from Passwords…", mtm, |sender| {
        let window = sender
            .downcast_ref::<objc2_app_kit::NSView>()
            .and_then(|view| view.window());
        if let Some(window) = window {
            import_passwords(&window);
        }
    });
    import.setFrame(rect(INNER - LEFT - 200.0, 68.0, 200.0, 28.0));
    passwords.addSubview(&import);
    let saved = LayoutView::new(mtm);
    let logins = crate::passwords::saved(app);
    let mut row = 4.0;
    if logins.is_empty() {
        let none = ui::label("None yet", 13.0, mtm);
        none.setTextColor(Some(&NSColor::secondaryLabelColor()));
        none.setFrame(rect(12.0, row + 6.0, 300.0, 18.0));
        saved.addSubview(&none);
        row += ROW;
    }
    for login in logins {
        let who = match login.username.as_str() {
            "" => login.host.clone(),
            username => format!("{}  ·  {username}", login.host),
        };
        let label = ui::label(&who, 13.0, mtm);
        label.setFrame(rect(12.0, row + 6.0, INNER - 2.0 * LEFT - 130.0, 18.0));
        saved.addSubview(&label);
        let delete = ui::text_button("Delete", mtm, move |_| {
            let login = login.clone();
            defer(move |app| {
                crate::passwords::forget(app, &login);
                rebuild(app, PASSWORDS);
            });
        });
        delete.setFrame(rect(INNER - 2.0 * LEFT - 110.0, row, 90.0, 28.0));
        saved.addSubview(&delete);
        row += ROW;
    }
    saved.setFrame(rect(0.0, 0.0, INNER - 2.0 * LEFT - 16.0, row + 4.0));
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setDocumentView(Some(&saved));
    scroll.setFrame(rect(LEFT, 100.0, INNER - 2.0 * LEFT, 170.0));
    passwords.addSubview(&scroll);
    name(&passwords, "Sites whose passwords are never saved", 286.0);
    let scroll = NSTextView::scrollableTextView(mtm);
    let never = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("This is what the method is for");
    never.setRichText(false);
    never.setAutomaticTextReplacementEnabled(false);
    never.setFont(Some(&crate::ui::font(12.0, 0.0)));
    never.setString(&ui::string(&settings.never_save_passwords.join("\n")));
    let password_controller =
        SettingsController::alloc(mtm).set_ivars((never.clone(), SiteList::NeverSavePasswords));
    // SAFETY: This is the right signature for `init`.
    let password_controller: Retained<SettingsController> =
        unsafe { msg_send![super(password_controller), init] };
    never.setDelegate(Some(ProtocolObject::from_ref(&*password_controller)));
    scroll.setFrame(rect(LEFT, 310.0, INNER - 2.0 * LEFT, HEIGHT - 310.0 - 40.0));
    passwords.addSubview(&scroll);

    // Shortcuts
    let keys = LayoutView::new(mtm);
    text(
        &keys,
        "Click a shortcut, then press the new keys. Delete removes it.",
        20.0,
    );
    let reset = ui::text_button("Use Defaults", mtm, move |_| {
        // The text view does not keep its delegate, so this closure does.
        let _ = (&controller, &blocker_controller, &password_controller);
        defer(|app| {
            app.change_settings(|settings| settings.shortcuts.clear());
            rebuild(app, SHORTCUTS);
        });
    });
    reset.setFrame(rect(INNER - LEFT - 124.0, HEIGHT - 52.0, 124.0, 28.0));
    keys.addSubview(&reset);

    let list = LayoutView::new(mtm);
    let shortcuts = Shortcuts(&settings);
    let commands = Command::ALL
        .iter()
        .copied()
        .filter(|command| command.is_rebindable());
    let mut row = 4.0;
    for command in commands {
        let label = ui::label(command.title(), 13.0, mtm);
        label.setFrame(rect(12.0, row + 6.0, 300.0, 18.0));
        list.addSubview(&label);
        let title = shortcut_title(shortcuts.get(command).as_ref());
        let button = ui::text_button(&title, mtm, move |sender| {
            if let Some(button) = sender.downcast_ref::<NSButton>() {
                record(command, button);
            }
        });
        button.setFrame(rect(INNER - 2.0 * LEFT - 170.0, row, 150.0, 28.0));
        list.addSubview(&button);
        row += ROW;
    }
    list.setFrame(rect(0.0, 0.0, INNER - 2.0 * LEFT - 16.0, row + 4.0));
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setDocumentView(Some(&list));
    scroll.setFrame(rect(LEFT, 44.0, INNER - 2.0 * LEFT, HEIGHT - 44.0 - 64.0));
    keys.addSubview(&scroll);

    let tabs = NSTabView::new(mtm);
    let tabs_and_views = [
        ("General", general),
        ("Appearance", appearance),
        ("Links", links),
        ("Extensions", extensions),
        ("Passwords", passwords),
        ("Shortcuts", keys),
    ];
    for (label, view) in tabs_and_views {
        let item = NSTabViewItem::new();
        item.setLabel(&ui::string(label));
        item.setView(Some(&view));
        tabs.addTabViewItem(&item);
    }
    tabs.selectTabViewItemAtIndex(tab as isize);
    tabs.setFrame(rect(12.0, 12.0, WIDTH - 24.0, HEIGHT + 36.0));
    let content = LayoutView::new(mtm);
    content.addSubview(&tabs);
    window.setContentView(Some(&content));
    window
}

/// A picture of a theme's colors for the list of themes: its background, foreground and accent
/// as dots. The default theme shows the system's, and a custom one not yet made shows rings.
pub fn swatch(colors: Option<Colors>, is_custom: bool) -> Retained<NSImage> {
    let draw = RcBlock::new(move |_: NSRect| -> Bool {
        let fills: [Option<Retained<NSColor>>; 3] = match colors {
            Some(colors) => [colors.background, colors.foreground, colors.accent]
                .map(|color| Some(crate::theme::ns_color(color, 1.0))),
            None if is_custom => [None, None, None],
            None => [
                Some(NSColor::windowBackgroundColor()),
                Some(NSColor::labelColor()),
                Some(NSColor::controlAccentColor()),
            ],
        };
        for (index, fill) in fills.iter().enumerate() {
            let dot = rect(1.0 + 13.0 * index as f64, 1.0, 10.0, 10.0);
            let path = NSBezierPath::bezierPathWithOvalInRect(dot);
            if let Some(fill) = fill {
                fill.setFill();
                path.fill();
            }
            NSColor::labelColor()
                .colorWithAlphaComponent(0.3)
                .setStroke();
            path.setLineWidth(0.5);
            path.stroke();
        }
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(38.0, 12.0), false, &draw)
}

/// Show a theme's colors in the color wells, or the system's for the default theme.
pub fn show_theme_colors(wells: &[Retained<NSColorWell>; 3], colors: Option<Colors>) {
    let shown = match colors {
        Some(colors) => [colors.background, colors.foreground, colors.accent]
            .map(|color| crate::theme::ns_color(color, 1.0)),
        None => [
            NSColor::windowBackgroundColor(),
            NSColor::labelColor(),
            NSColor::controlAccentColor(),
        ],
    };
    for (well, color) in wells.iter().zip(shown) {
        well.setColor(&color);
    }
}

/// The colors the color wells show.
pub fn well_colors(wells: &[Retained<NSColorWell>; 3]) -> Option<Colors> {
    let rgb = |well: &NSColorWell| {
        let color = well
            .color()
            .colorUsingColorSpace(&objc2_app_kit::NSColorSpace::sRGBColorSpace())?;
        let part = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        Some(Rgb(
            part(color.redComponent()),
            part(color.greenComponent()),
            part(color.blueComponent()),
        ))
    };
    Some(Colors {
        background: rgb(&wells[0])?,
        foreground: rgb(&wells[1])?,
        accent: rgb(&wells[2])?,
    })
}

/// Show the settings again after something changed all of them.
fn rebuild(app: &App, tab: usize) {
    let mut panels = app.panels.borrow_mut();
    let Some(index) = panels.iter().position(|(name, _)| *name == "settings") else {
        return;
    };
    let (_, old) = panels.remove(index);
    drop(panels);
    let frame = old.frame();
    old.close();
    let window = create(app, tab);
    window.setFrame_display(frame, true);
    app.panels.borrow_mut().push(("settings", window.clone()));
    window.makeKeyAndOrderFront(None);
}

fn shortcut_title(shortcut: Option<&Shortcut>) -> String {
    shortcut.map_or_else(|| "None".to_owned(), Shortcut::symbols)
}

/// Wait for the keys of a new shortcut.
fn record(command: Command, button: &NSButton) {
    stop_recording(None);
    button.setTitle(ns_string!("Press keys…"));
    let handler = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: The event is valid during the call.
        recorded(unsafe { event.as_ref() });
        // The keys must not do anything else.
        std::ptr::null_mut()
    });
    // SAFETY: The handler returns nothing or a valid event.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
    };
    if let Some(monitor) = monitor {
        RECORDING.set(Some(Recording {
            command,
            button: ui::keep(button),
            monitor,
        }));
    }
}

/// Stop waiting, and show a title or else the shortcut from before.
fn stop_recording(title: Option<&str>) {
    let Some(recording) = RECORDING.take() else {
        return;
    };
    // SAFETY: This is what the method is for.
    unsafe { NSEvent::removeMonitor(&recording.monitor) };
    let title = match title {
        Some(title) => title.to_owned(),
        None => App::get().map_or_else(String::new, |app| {
            shortcut_title(Shortcuts(&app.settings()).get(recording.command).as_ref())
        }),
    };
    recording.button.setTitle(&ui::string(&title));
}

fn recorded(event: &NSEvent) {
    let Some((command, button)) = RECORDING.with_borrow(|recording| {
        recording
            .as_ref()
            .map(|recording| (recording.command, recording.button.clone()))
    }) else {
        return;
    };
    let key = match event.keyCode() {
        0x35 => return stop_recording(None),
        0x33 => return save(command, None),
        0x7b => "left".to_owned(),
        0x7c => "right".to_owned(),
        0x7d => "down".to_owned(),
        0x7e => "up".to_owned(),
        _ => event
            .charactersByApplyingModifiers(NSEventModifierFlags::empty())
            .map(|characters| characters.to_string())
            .unwrap_or_default(),
    };
    let flags = event.modifierFlags();
    let shortcut = Shortcut {
        main: flags.contains(NSEventModifierFlags::Command),
        control: flags.contains(NSEventModifierFlags::Control),
        option: flags.contains(NSEventModifierFlags::Option),
        shift: flags.contains(NSEventModifierFlags::Shift),
        key,
    };
    // Reading it again finds out whether it is usable.
    let Ok(shortcut) = shortcut.to_string().parse::<Shortcut>() else {
        button.setTitle(ns_string!("Add ⌘, ⌥ or ⌃"));
        return;
    };
    let Some(app) = App::get() else {
        return;
    };
    let settings = app.settings();
    let Some(other) = Shortcuts(&settings).conflict(command, &shortcut) else {
        return save(command, Some(shortcut));
    };
    stop_recording(None);
    let window = button.window();
    let message = match other.is_rebindable() {
        true => "You can take it from that command.",
        false => "That command cannot be changed. Please choose other keys.",
    };
    let buttons: &[_] = match other.is_rebindable() {
        true => &["Use Here", "Cancel"],
        false => &["OK"],
    };
    ui::alert(
        window.as_deref(),
        &format!(
            "{} is already used for “{}”",
            shortcut.symbols(),
            other.title()
        ),
        message,
        buttons,
        None,
        app.mtm,
        move |choice| {
            if choice == 0 && other.is_rebindable() {
                defer(move |app| {
                    app.change_settings(|settings| {
                        settings
                            .shortcuts
                            .insert(other.name().to_owned(), String::new());
                        settings
                            .shortcuts
                            .insert(command.name().to_owned(), shortcut.to_string());
                    });
                    rebuild(app, SHORTCUTS);
                });
            }
        },
    );
}

fn save(command: Command, shortcut: Option<Shortcut>) {
    stop_recording(Some(&shortcut_title(shortcut.as_ref())));
    defer(move |app| {
        let text = shortcut.map_or_else(String::new, |shortcut| shortcut.to_string());
        app.change_settings(|settings| {
            settings.shortcuts.insert(command.name().to_owned(), text);
        });
    });
}

/// Let the user choose a CSV file of passwords, exported by the Passwords app or a browser, and
/// keep its logins. The file holds the passwords as plain text, so the user may throw it away.
pub fn import_passwords(window: &NSWindow) {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm);
    panel.setMessage(Some(&ui::string(
        "In Passwords, choose File > Export All Passwords to File, then choose that file here.",
    )));
    let chosen = panel.clone();
    let done = block2::RcBlock::new(move |response: isize| {
        let url = chosen.URL();
        let Some(url) = url.filter(|_| response == objc2_app_kit::NSModalResponseOK) else {
            return;
        };
        let Some(path) = url.path().map(|path| path.to_string()) else {
            return;
        };
        defer(move |app| {
            let text = std::fs::read(&path)
                .map(|data| String::from_utf8_lossy(&data).into_owned())
                .unwrap_or_default();
            let logins = linktree::logins::logins_in_csv(&text);
            if logins.is_empty() {
                ui::alert(
                    None,
                    "There are no passwords in this file",
                    "Choose a CSV file exported by Passwords, Safari, Chrome or Firefox.",
                    &["OK"],
                    None,
                    app.mtm,
                    |_| {},
                );
                return;
            }
            let (count, error) = crate::passwords::import(app, &logins);
            let mut message = String::from(
                "The file still holds your passwords as plain text, readable by anyone who can \
                 open it.",
            );
            if let Some(error) = error {
                message = format!(
                    "{} could not be kept: {error}\n\n{message}",
                    logins.len() - count
                );
            }
            ui::alert(
                None,
                &format!("Imported {count} passwords"),
                &message,
                &["Move File to Trash", "Keep File"],
                None,
                app.mtm,
                move |button| {
                    if button == 0 {
                        let url = objc2_foundation::NSURL::fileURLWithPath(&ui::string(&path));
                        let trashed = objc2_foundation::NSFileManager::defaultManager()
                            .trashItemAtURL_resultingItemURL_error(&url, None);
                        if let Err(error) = trashed {
                            log::warn!("Could not move the passwords file to the Trash: {error:?}");
                        }
                    }
                },
            );
        });
    });
    panel.beginSheetModalForWindow_completionHandler(window, &done);
}
