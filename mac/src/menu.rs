/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The menu bar.

use std::ptr::NonNull;

use linktree::{Command, Shortcut, Shortcuts, WindowState};
use objc2::runtime::Sel;
use objc2::sel;
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask,
    NSEventModifierFlags, NSMenu, NSMenuItem,
};

use crate::app::App;
use crate::{import, settings, ui};

/// The tags of menu items start here, as the default tag is 0.
const FIRST_TAG: isize = 100;

/// Build the menu bar, with the shortcuts from the settings.
pub fn install(app: &App) {
    let mtm = app.mtm;
    let settings = app.settings();
    let shortcuts = Shortcuts(&settings);
    let bar = NSMenu::new(mtm);
    let add_menu = |title: &str| {
        let item = NSMenuItem::new(mtm);
        let menu = NSMenu::new(mtm);
        menu.setTitle(&ui::string(title));
        item.setSubmenu(Some(&menu));
        bar.addItem(&item);
        menu
    };
    let command = |menu: &NSMenu, command: Command| {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&ui::string(command.title()));
        // SAFETY: The delegate of the app understands the action.
        unsafe { item.setAction(Some(sel!(performCommand:))) };
        let index = Command::ALL.iter().position(|other| *other == command);
        item.setTag(FIRST_TAG + index.unwrap_or_default() as isize);
        if let Some(shortcut) = shortcuts.get(command) {
            let (key, modifiers) = key_equivalent(&shortcut);
            item.setKeyEquivalent(&ui::string(&key));
            item.setKeyEquivalentModifierMask(modifiers);
        }
        menu.addItem(&item);
    };
    let system = |menu: &NSMenu, title: &str, action: Sel, key: &str, modifiers| {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&ui::string(title));
        // SAFETY: These are standard actions.
        unsafe { item.setAction(Some(action)) };
        item.setKeyEquivalent(&ui::string(key));
        item.setKeyEquivalentModifierMask(modifiers);
        menu.addItem(&item);
        item
    };
    let separate = |menu: &NSMenu| menu.addItem(&NSMenuItem::separatorItem(mtm));
    let plain = NSEventModifierFlags::Command;

    let menu = add_menu("T-Shirt");
    system(&menu, "About T-Shirt", sel!(showAbout:), "", plain);
    system(
        &menu,
        "Check for Updates…",
        sel!(checkForUpdates:),
        "",
        plain,
    );
    separate(&menu);
    command(&menu, Command::Settings);
    if crate::sync::is_available() {
        command(&menu, Command::Sync);
    }
    command(&menu, Command::Passwords);
    separate(&menu);
    let services = NSMenu::new(mtm);
    system(&menu, "Services", sel!(submenuAction:), "", plain).setSubmenu(Some(&services));
    NSApplication::sharedApplication(mtm).setServicesMenu(Some(&services));
    separate(&menu);
    system(&menu, "Hide T-Shirt", sel!(hide:), "h", plain);
    system(
        &menu,
        "Hide Others",
        sel!(hideOtherApplications:),
        "h",
        plain | NSEventModifierFlags::Option,
    );
    system(&menu, "Show All", sel!(unhideAllApplications:), "", plain);
    separate(&menu);
    system(&menu, "Quit T-Shirt", sel!(terminate:), "q", plain);

    let menu = add_menu("File");
    for group in [
        &[Command::NewWindow, Command::NewPrivateWindow][..],
        &[
            Command::NewTee,
            Command::NewSubtee,
            Command::NewSideTee,
            Command::NewProject,
            Command::NewFolder,
            Command::NewNote,
        ],
        &[
            Command::Duplicate,
            Command::CopyLink,
            Command::CopyMarkdown,
            Command::Import,
        ],
        &[Command::Print],
        &[
            Command::EditLink,
            Command::EditName,
            Command::SetIcon,
            Command::ToggleLock,
            Command::ToggleMute,
        ],
        &[Command::Delete, Command::DeleteBranch, Command::UndoDelete],
    ] {
        if menu.numberOfItems() > 0 {
            separate(&menu);
        }
        for item in group {
            command(&menu, *item);
        }
    }
    separate(&menu);
    system(&menu, "Close Window", sel!(performClose:), "", plain);

    let menu = add_menu("Edit");
    let shift = plain | NSEventModifierFlags::Shift;
    system(&menu, "Undo", sel!(undo:), "z", plain);
    system(&menu, "Redo", sel!(redo:), "z", shift);
    separate(&menu);
    system(&menu, "Cut", sel!(cut:), "x", plain);
    system(&menu, "Copy", sel!(copy:), "c", plain);
    system(&menu, "Paste", sel!(paste:), "v", plain);
    // The window's controller pastes plain text into whatever has the keyboard.
    system(
        &menu,
        "Paste and Match Style",
        sel!(pasteAndMatchStyle:),
        "v",
        shift,
    );
    system(&menu, "Select All", sel!(selectAll:), "a", plain);
    separate(&menu);
    for item in [
        Command::Find,
        Command::FindNext,
        Command::FindPrevious,
        Command::ToggleFind,
    ] {
        command(&menu, item);
    }

    // The look of a note's text. The window's controller acts on these, through the chain of
    // responders, when a note has the keyboard.
    let menu = add_menu("Format");
    let shifted = NSEventModifierFlags::Command | NSEventModifierFlags::Shift;
    for (title, action, key, modifiers) in [
        ("Bold", sel!(formatBold:), "b", plain),
        ("Italic", sel!(formatItalic:), "i", plain),
        ("Strikethrough", sel!(formatStrikethrough:), "x", shifted),
        ("Bulleted List", sel!(formatBulletedList:), "8", shifted),
        ("Checklist", sel!(formatChecklist:), "9", shifted),
    ] {
        system(&menu, title, action, key, modifiers);
        if title == "Strikethrough" {
            separate(&menu);
        }
    }

    let menu = add_menu("View");
    for item in [
        Command::ToggleSidebar,
        Command::ToggleHistory,
        Command::ToggleDownloads,
        Command::ToggleFocus,
    ] {
        command(&menu, item);
    }
    separate(&menu);
    for item in [Command::ActualSize, Command::ZoomIn, Command::ZoomOut] {
        command(&menu, item);
    }
    separate(&menu);
    command(&menu, Command::FullScreen);

    let menu = add_menu("Navigation");
    for group in [
        &[
            Command::Back,
            Command::Forward,
            Command::Reload,
            Command::ForceReload,
        ][..],
        &[Command::ToggleLinks],
        &[
            Command::SelectAbove,
            Command::SelectBelow,
            Command::Collapse,
            Command::Expand,
            Command::CollapseAll,
        ],
        &[
            Command::MoveUp,
            Command::MoveDown,
            Command::MoveLeft,
            Command::MoveRight,
        ],
    ] {
        if menu.numberOfItems() > 0 {
            separate(&menu);
        }
        for item in group {
            command(&menu, *item);
        }
    }

    let menu = add_menu("Bookmarks");
    command(&menu, Command::Bookmark);
    separate(&menu);
    let browsers = NSMenu::new(mtm);
    for (index, browser) in crate::bookmark_import::browsers().iter().enumerate() {
        let item = system(&browsers, browser.name, sel!(importBookmarks:), "", plain);
        item.setTag(index as isize);
    }
    system(
        &menu,
        "Import Bookmarks From",
        sel!(submenuAction:),
        "",
        plain,
    )
    .setSubmenu(Some(&browsers));

    let menu = add_menu("Extensions");
    command(&menu, Command::BlockAdsOnSite);
    command(&menu, Command::ToggleAdBlocker);
    separate(&menu);
    command(&menu, Command::Extensions);

    let menu = add_menu("Window");
    system(&menu, "Minimize", sel!(performMiniaturize:), "m", plain);
    system(&menu, "Zoom", sel!(performZoom:), "", plain);
    separate(&menu);
    system(
        &menu,
        "Bring All to Front",
        sel!(arrangeInFront:),
        "",
        plain,
    );

    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setMainMenu(Some(&bar));
    ns_app.setWindowsMenu(Some(&menu));
}

/// Let shortcuts without ⌘, such as ⌥L, work everywhere. AppKit only looks for them in the menu
/// when nothing else wants the key, but pages and text fields want every key.
///
/// ⇧⌘V goes to the menu first too: some pages, such as Google Docs, take it and paste with the
/// formatting anyway, so Paste and Match Style would never be asked.
pub fn watch_option_shortcuts(app: &App) {
    let mtm = app.mtm;
    let handler = block2::RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: The event is valid during the call.
        let event_ref = unsafe { event.as_ref() };
        let flags = event_ref.modifierFlags();
        let may_be_shortcut = (!flags.contains(NSEventModifierFlags::Command) &&
            flags.intersects(NSEventModifierFlags::Option | NSEventModifierFlags::Control)) ||
            is_paste_and_match_style(event_ref);
        let is_used = may_be_shortcut &&
            NSApplication::sharedApplication(mtm)
                .mainMenu()
                .is_some_and(|menu| menu.performKeyEquivalent(event_ref));
        match is_used {
            true => std::ptr::null_mut(),
            false => event.as_ptr(),
        }
    });
    // SAFETY: The handler returns nothing or a valid event.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
    };
    // It is needed for as long as the app runs.
    std::mem::forget(monitor);
}

/// Whether a key is ⇧⌘V, with no other modifiers.
fn is_paste_and_match_style(event: &NSEvent) -> bool {
    let modifiers = event.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;
    modifiers == NSEventModifierFlags::Command | NSEventModifierFlags::Shift &&
        event
            .charactersIgnoringModifiers()
            .is_some_and(|key| key.to_string().eq_ignore_ascii_case("v"))
}

/// A shortcut in the form that menu items need.
fn key_equivalent(shortcut: &Shortcut) -> (String, NSEventModifierFlags) {
    let mut modifiers = NSEventModifierFlags::empty();
    modifiers.set(NSEventModifierFlags::Command, shortcut.main);
    modifiers.set(NSEventModifierFlags::Control, shortcut.control);
    modifiers.set(NSEventModifierFlags::Option, shortcut.option);
    modifiers.set(NSEventModifierFlags::Shift, shortcut.shift);
    let key = match shortcut.key.as_str() {
        "up" => "\u{F700}",
        "down" => "\u{F701}",
        "left" => "\u{F702}",
        "right" => "\u{F703}",
        key => key,
    };
    (key.to_owned(), modifiers)
}

fn command_of(tag: isize) -> Option<Command> {
    let index = usize::try_from(tag - FIRST_TAG).ok()?;
    Command::ALL.get(index).copied()
}

pub fn perform(app: &App, tag: isize) {
    if let Some(command) = command_of(tag) {
        perform_command(app, command);
    }
}

pub fn perform_command(app: &App, command: Command) {
    if command == Command::Delete && app.close_panel_window() {
        return;
    }
    match command {
        Command::NewWindow => {
            // The new window starts out looking like the current one.
            let state = app
                .front_window()
                .map_or_else(WindowState::default, |window| {
                    let state = window.state(app);
                    WindowState {
                        frame: None,
                        selected: None,
                        ..state
                    }
                });
            let window = app.open_window(state);
            // The page that the settings name, or else the start page.
            let page = app.settings().new_window_page;
            if !page.is_empty() {
                window.open_new(app, &page);
            }
        },
        Command::NewPrivateWindow => {
            app.open_private_window();
        },
        Command::Settings => settings::show(app),
        Command::Sync if crate::sync::is_available() => settings::show_sync(app),
        Command::Sync => {},
        Command::Passwords => crate::password_manager::show(app),
        Command::Extensions => settings::show_extensions(app),
        Command::Import => import::show(app),
        _ => {
            let window = match app.front_window() {
                Some(window) => window,
                None => app.open_window(WindowState::default()),
            };
            if window.is_available(app, command) {
                window.perform(app, command);
            }
        },
    }
}

/// Decide whether a menu item can be used, and keep its checkmark and title up to date.
pub fn validate(app: &App, item: &NSMenuItem) -> bool {
    let Some(command) = command_of(item.tag()) else {
        return true;
    };
    let Some(window) = app.front_window() else {
        return matches!(
            command,
            Command::NewWindow |
                Command::NewPrivateWindow |
                Command::Settings |
                Command::Sync |
                Command::Passwords |
                Command::Extensions |
                Command::ToggleAdBlocker |
                Command::Import |
                Command::NewProject |
                Command::NewTee
        );
    };
    item.setState(match window.is_on(app, command) {
        true => NSControlStateValueOn,
        false => NSControlStateValueOff,
    });
    window.is_available(app, command)
}
