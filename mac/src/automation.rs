/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Drives the app for tests, with commands from the standard input. Positions count from the top
//! left of the front window. This is only built with the `automation` feature.

use std::io::BufRead;

use linktree::Shortcut;
use objc2::rc::Retained;
use objc2::{AnyThread, Message};
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSEvent,
    NSEventModifierFlags, NSEventType, NSTableViewDropOperation, NSTextField, NSWindow,
};
use objc2_core_foundation::CGRect;
use objc2_core_graphics::{CGEvent, CGEventFlags, CGWindowImageOption, CGWindowListOption};
use objc2_foundation::{NSDictionary, NSIndexSet, NSPoint, NSProcessInfo, NSSize};

use crate::app::App;
use crate::page::Playback;
use crate::page_view::PageView;
use crate::run_loop::defer_from_any_thread;
use crate::ui;

/// Prints what the app logs, so that tests can look for things that must not be there.
struct Logger;

impl log::Log for Logger {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        eprintln!("{}: {}", record.level(), record.args());
    }

    fn flush(&self) {}
}

/// Try the sync without its page in the settings. Prints how each step went.
fn sync(app: &App, rest: &str) {
    use linktree::sync::items::Choices;

    use crate::sync;

    fn say<T: std::fmt::Debug>(step: &'static str) -> impl FnOnce(&App, T) {
        move |_, result| println!("sync {step} {result:?}")
    }
    let (step, value) = rest.split_once(' ').unwrap_or((rest, ""));
    let choices = Choices {
        settings: value.contains("settings"),
        themes: value.contains("themes"),
        shortcuts: value.contains("shortcuts"),
        sites: value.contains("sites"),
        passwords: value.contains("passwords"),
        tees: value.contains("tees"),
        bookmarks: value.contains("bookmarks"),
    };
    let text = value.to_owned();
    // Codes are secrets, but a test has to know them.
    let show = |code: [u8; 16]| linktree::sync::secrets::show_recovery_code(&code);
    match step {
        "email" => sync::send_code(text, say("email")),
        "code" => {
            let email = text.split(' ').next().unwrap_or_default().to_owned();
            let code = text.split(' ').nth(1).unwrap_or_default().to_owned();
            sync::log_in(email, code, say("code"));
        },
        "create" => sync::create(text.into(), move |_, code| {
            println!("sync create {:?}", code.map(show));
        }),
        "unlock" => sync::unlock(text.into(), say("unlock")),
        "recover" => {
            let (code, password) = text.split_once(' ').unwrap_or_default();
            match linktree::sync::secrets::read_recovery_code(code) {
                Some(code) => sync::unlock_with_recovery(code, password.to_owned().into(), say("recover")),
                None => println!("sync recover not a code"),
            }
        },
        "begin" => sync::begin(app, choices, say("begin")),
        "choose" => println!("sync choose {:?}", sync::choose(app, choices)),
        "now" => sync::sync_now(app),
        "status" => println!("sync status {:?}", sync::status()),
        "cancel" => sync::cancel(),
        "password" => sync::change_password(app, text.into(), say("password")),
        "recovery" => sync::change_recovery_code(app, move |_, code| {
            println!("sync recovery {:?}", code.map(show));
        }),
        "others" => sync::log_out_others(app, text.into(), move |_, code| {
            println!("sync others {:?}", code.map(show));
        }),
        "logout" => sync::log_out(app),
        "undo" => sync::undo_join(app),
        "delete" => sync::delete_account(app, say("delete")),
        "startover" => sync::start_over(false, say("startover")),
        "finishstartover" => sync::start_over(true, say("finishstartover")),
        "keep" => sync::keep_data(app, say("keep")),
        "send" => sync::send_this_macs_data(app),
        _ => println!("sync what"),
    }
}

pub fn start() {
    let _ = log::set_logger(&Logger);
    log::set_max_level(log::LevelFilter::Trace);
    std::thread::spawn(|| {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            defer_from_any_thread(move |app| {
                run(app, &line);
            });
        }
    });
}

fn run(app: &App, line: &str) {
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let numbers: Vec<f64> = rest
        .split_whitespace()
        .filter_map(|number| number.parse().ok())
        .collect();
    let ns_app = NSApplication::sharedApplication(app.mtm);
    if command == "sync" {
        sync(app, rest);
        return;
    }
    if command == "setting" {
        // Set a setting by its name, or print it.
        let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut settings = serde_json::to_value(app.settings()).unwrap_or_default();
        if !value.is_empty() {
            settings[name] = serde_json::from_str(value).unwrap_or_else(|_| value.into());
            if let Ok(changed) = serde_json::from_value(settings.clone()) {
                app.change_settings(|settings| *settings = changed);
            }
        }
        println!("setting {name} {}", settings[name]);
        return;
    }
    if command == "reopen" {
        // What clicking the icon in the Dock does when no window is open.
        use objc2_app_kit::NSApplicationDelegate;
        if let Some(delegate) = ns_app.delegate() {
            delegate.applicationShouldHandleReopen_hasVisibleWindows(&ns_app, false);
        }
        return;
    }
    let key_window = || {
        ns_app
            .keyWindow()
            .or_else(|| Some(app.front_window()?.ns.clone()))
    };
    let Some(ns_window) = key_window() else {
        println!("no window");
        return;
    };
    let flags = match rest {
        _ if rest.ends_with("cmd") => NSEventModifierFlags::Command,
        _ if rest.ends_with("shift") => NSEventModifierFlags::Shift,
        _ => NSEventModifierFlags::empty(),
    };
    match (command, &numbers[..]) {
        ("click", [x, y, ..]) => {
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::MouseMoved,
                *x,
                *y,
                flags,
                0,
            );
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::LeftMouseDown,
                *x,
                *y,
                flags,
                1,
            );
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::LeftMouseUp,
                *x,
                *y,
                flags,
                1,
            );
        },
        ("doubleclick", [x, y]) => {
            for count in [1, 2] {
                mouse(
                    &ns_app,
                    &ns_window,
                    NSEventType::LeftMouseDown,
                    *x,
                    *y,
                    flags,
                    count,
                );
                mouse(
                    &ns_app,
                    &ns_window,
                    NSEventType::LeftMouseUp,
                    *x,
                    *y,
                    flags,
                    count,
                );
            }
        },
        ("middleclick", [x, y]) => {
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::OtherMouseDown,
                *x,
                *y,
                flags,
                1,
            );
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::OtherMouseUp,
                *x,
                *y,
                flags,
                1,
            );
        },
        // Tell the views under a point that the pointer came onto them, as the window server
        // does for a real pointer but not for events made up here.
        ("hover", [x, y]) => {
            let point = NSPoint::new(*x, ns_window.frame().size.height - *y);
            // SAFETY: The event carries no user data.
            let event = unsafe { NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
                NSEventType::MouseEntered,
                point,
                flags,
                NSProcessInfo::processInfo().systemUptime(),
                ns_window.windowNumber(),
                None,
                0,
                0,
                std::ptr::null_mut(),
            ) };
            let mut view = ns_window.contentView().and_then(|view| view.hitTest(point));
            while let (Some(current), Some(event)) = (view, event.as_deref()) {
                for area in current.trackingAreas() {
                    if let Some(owner) = area.owner() {
                        // SAFETY: Owners of tracking areas take their events.
                        let _: () = unsafe { objc2::msg_send![&*owner, mouseEntered: event] };
                    }
                }
                // SAFETY: The view is in the window, so its superview is too.
                view = unsafe { current.superview() };
            }
        },
        ("move", [x, y]) => {
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::MouseMoved,
                *x,
                *y,
                flags,
                0,
            );
        },
        ("key", _) => match rest {
            "return" => key(
                &ns_app,
                &ns_window,
                "\r",
                0x24,
                NSEventModifierFlags::empty(),
            ),
            "escape" => key(
                &ns_app,
                &ns_window,
                "\u{1b}",
                0x35,
                NSEventModifierFlags::empty(),
            ),
            "tab" => key(
                &ns_app,
                &ns_window,
                "\t",
                0x30,
                NSEventModifierFlags::empty(),
            ),
            "up" => key(
                &ns_app,
                &ns_window,
                "\u{f700}",
                0x7e,
                NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function,
            ),
            "down" => key(
                &ns_app,
                &ns_window,
                "\u{f701}",
                0x7d,
                NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function,
            ),
            _ => match rest.parse::<Shortcut>() {
                Ok(shortcut) => press(&ns_app, &ns_window, &shortcut),
                Err(()) => println!("unknown key"),
            },
        },
        ("type", _) => {
            for character in rest.chars() {
                let code = key_code(&character.to_lowercase().to_string());
                let text = character.to_string();
                key(
                    &ns_app,
                    &ns_window,
                    &text,
                    code,
                    NSEventModifierFlags::empty(),
                );
            }
        },
        ("resize", [width, height]) => {
            let mut frame = ns_window.frame();
            frame.size = NSSize::new(*width, *height);
            ns_window.setFrame_display(frame, true);
        },
        ("open", _) => {
            if let Some(window) = app.front_window() {
                window.open_new(app, rest);
            }
        },
        ("import", _) => {
            let text = std::fs::read_to_string(rest).unwrap_or_default();
            let top = linktree::Place {
                parent: None,
                index: 0,
            };
            let _ = app.edit(|library| library.add_all(linktree::markdown::parse(&text), top));
        },
        ("export", _) => {
            let library = app.library.borrow();
            let ids = library.tree().children(None).to_vec();
            print!("{}", linktree::markdown::export(library.tree(), &ids));
        },
        ("js", _) => {
            let page = app.front_window().and_then(|window| window.current_page());
            match page {
                Some(page) => page.webview.evaluate_javascript(rest, |result| {
                    println!("{result:?}");
                }),
                None => println!("no page"),
            }
            crate::run_loop::wake();
        },
        ("sheet", [button]) => {
            // A dialog of the window of passwords before one of the browser's.
            let ns_window = crate::password_manager::window_for_test()
                .filter(|window| window.attachedSheet().is_some())
                .unwrap_or_else(|| ns_window.clone());
            // Press a button of the dialog that is open.
            let sheet = ns_window.attachedSheet().unwrap_or(ns_window);
            let codes = objc2_app_kit::NSAlertFirstButtonReturn + *button as isize;
            match sheet.sheetParent() {
                Some(parent) => parent.endSheet_returnCode(&sheet, codes),
                None => println!("no dialog"),
            }
        },
        ("dialog", _) => {
            // A dialog of the window of passwords before one of the browser's.
            let ns_window = crate::password_manager::window_for_test()
                .filter(|window| window.attachedSheet().is_some())
                .unwrap_or_else(|| ns_window.clone());
            // The text of the dialog that is open.
            fn texts(view: &objc2_app_kit::NSView, found: &mut Vec<String>) {
                if let Ok(field) = view.retain().downcast::<NSTextField>() &&
                    !field.isEditable()
                {
                    found.push(field.stringValue().to_string());
                }
                for subview in view.subviews() {
                    texts(&subview, found);
                }
            }
            let sheet = ns_window.attachedSheet().unwrap_or(ns_window);
            let mut found = Vec::new();
            if let Some(content) = sheet.contentView() {
                texts(&content, &mut found);
            }
            println!("dialog {}", found.join(" | "));
        },
        ("fill", _) => {
            // A dialog of the window of passwords before one of the browser's.
            let ns_window = match crate::password_manager::window_for_test()
                .and_then(|window| window.attachedSheet())
            {
                Some(sheet) => sheet,
                None => ns_window.clone(),
            };
            // Put text in the text fields of the open dialog, in order, one word each.
            fn fields(view: &objc2_app_kit::NSView, found: &mut Vec<Retained<NSTextField>>) {
                if let Ok(field) = view.retain().downcast::<NSTextField>() &&
                    field.isEditable()
                {
                    found.push(field);
                }
                for subview in view.subviews() {
                    fields(&subview, found);
                }
            }
            let mut found = Vec::new();
            if let Some(content) = ns_window.contentView() {
                fields(&content, &mut found);
            }
            for (field, word) in found.iter().zip(rest.split(' ')) {
                field.setStringValue(&ui::string(word));
            }
            println!("filled {}", found.len());
        },
        ("shot", _) => println!("shot {}", take_picture(&ns_window, rest)),
        ("drop", [from, to, x]) => {
            // Let go of a row above another one, with the mouse at a horizontal position.
            let Some(window) = app.front_window() else {
                return;
            };
            let rows = window.rows.borrow().clone();
            let on = rest.ends_with("on");
            let operation = match on {
                true => NSTableViewDropOperation::On,
                false => NSTableViewDropOperation::Above,
            };
            let place = window.sidebar.drop_place(
                window.library.borrow().tree(),
                &rows,
                *to as usize,
                operation,
                *x,
            );
            window.drop_rows(app, &[rows[*from as usize].id], place);
        },
        ("drag", [row]) => {
            // Put what dragging a row offers to other apps on a pasteboard, and describe it.
            use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSTableViewDataSource};
            let Some(window) = app.front_window() else {
                return;
            };
            let writer = window
                .controller
                .tableView_pasteboardWriterForRow(&window.sidebar.table, *row as isize);
            if let Some(writer) = writer {
                let pasteboard = NSPasteboard::pasteboardWithUniqueName();
                let items = objc2_foundation::NSArray::from_retained_slice(&[writer]);
                pasteboard.writeObjects(&items);
                let types = pasteboard.types().map(|types| {
                    types
                        .iter()
                        .map(|name| name.to_string())
                        .collect::<Vec<_>>()
                });
                println!("{types:?}");
                // SAFETY: The constant is always there.
                let text = pasteboard.stringForType(unsafe { NSPasteboardTypeString });
                println!("{}", text.map(|text| text.to_string()).unwrap_or_default());
            }
            println!("end");
        },
        ("crash", _) => {
            if let Some(window) = app.front_window() &&
                let Some(page) = window.current_page()
            {
                *page.crash.borrow_mut() = Some("Test".to_owned());
                window.show_content(app);
            }
        },
        ("rightclick", [x, y]) => {
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::RightMouseDown,
                *x,
                *y,
                flags,
                1,
            );
            mouse(
                &ns_app,
                &ns_window,
                NSEventType::RightMouseUp,
                *x,
                *y,
                flags,
                1,
            );
        },
        ("note", _) => {
            // Type into the note as if it had the focus.
            if let Some(window) = app.front_window() {
                window.focus_note_text();
                if let Some(text) = window
                    .ns
                    .firstResponder()
                    .and_then(|view| view.downcast::<objc2_app_kit::NSTextView>().ok())
                {
                    use objc2_app_kit::NSTextInputClient;
                    let none =
                        objc2_foundation::NSRange::new(objc2_foundation::NSNotFound as usize, 0);
                    // SAFETY: The text is a string.
                    unsafe { text.insertText_replacementRange(&ui::string(rest), none) };
                }
            }
        },
        ("pageclick", [x, y]) => {
            if let Some(window) = app.front_window() {
                window.click_page_for_test(*x, *y, 1);
            }
        },
        ("pagedoubleclick", [x, y]) => {
            // Selects a word, like a double-click.
            if let Some(window) = app.front_window() {
                window.click_page_for_test(*x, *y, 1);
                window.click_page_for_test(*x, *y, 2);
            }
        },
        ("front", _) => {
            // Full screen only works for an app in front.
            ns_app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Regular);
            #[allow(deprecated)] // The replacement waits for the app in front to give way.
            ns_app.activateIgnoringOtherApps(true);
            ns_window.makeKeyAndOrderFront(None);
        },
        ("transparency", [percent]) => {
            app.change_settings(|settings| settings.transparency = *percent as u8);
        },
        ("welcomestep", [step]) => {
            if let Some(window) = app.front_window() {
                window.welcome_step_for_test(app, *step as usize);
            }
        },
        ("passwords", _) => match rest {
            "open" => crate::password_manager::show(app),
            "close" => crate::password_manager::close_for_test(),
            "reveal" => crate::password_manager::reveal_for_test(),
            "" => println!("passwords {}", crate::password_manager::describe()),
            _ if rest.starts_with("shot ") => {
                if let Some(window) = crate::password_manager::window_for_test() {
                    println!("shot {}", take_picture(&window, &rest[5..]));
                }
            },
            _ => match rest.strip_prefix("search ") {
                Some(text) => crate::password_manager::search_for_test(text),
                None => match rest.strip_prefix("select ").and_then(|n| n.parse().ok()) {
                    Some(index) => crate::password_manager::select_for_test(index),
                    None => println!("unknown passwords command"),
                },
            },
        },
        ("player", _) => {
            if let Some(window) = app.front_window() {
                println!("player {}", window.sidebar.player.describe());
            }
        },
        ("playerskip", _) => {
            if let Some(page) = app
                .front_window()
                .and_then(|window| window.sidebar.player.playing_page())
            {
                page.skip(rest == "next");
            }
        },
        ("action", _) => {
            // Send an action such as `copy:` along the chain of responders, as a menu item would.
            let name = std::ffi::CString::new(rest).unwrap_or_default();
            let action = objc2::runtime::Sel::register(&name);
            println!("action {}", unsafe {
                ns_app.sendAction_to_from(action, None, None)
            });
        },
        ("suggestions", _) => {
            println!("suggestions {:?}", crate::passwords::suggestions_for_test())
        },
        ("choosesuggestion", [index]) => {
            crate::passwords::choose_suggestion_for_test(*index as isize)
        },
        ("responder", _) => {
            let name = app
                .front_window()
                .and_then(|window| window.ns.firstResponder())
                .map(|responder| responder.class().name().to_string_lossy().into_owned());
            println!("responder {name:?}");
        },
        ("star", [index]) => {
            let id = {
                let library = app.library.borrow();
                let tree = library.tree();
                tree.bookmarks()
                    .and_then(|folder| tree.children(Some(folder)).get(*index as usize).copied())
            };
            if let Some(id) = id {
                println!("starred {}", crate::bookmark_manager::toggle_star(app, id));
            }
        },
        ("startgo", _) => {
            if let Some(window) = app.front_window() {
                window.go_from_start(app, rest);
            }
        },
        ("newwindowpage", _) => {
            app.change_settings(|settings| settings.new_window_page = rest.into())
        },
        ("rowmenuitem", [row, index]) => {
            // Choose an item of a row's menu, by its place.
            let Some(window) = app.front_window() else {
                return;
            };
            let id = window.rows.borrow()[*row as usize].id;
            let menu = window.sidebar.row_menu(app, &window, vec![id]);
            if let Some(item) = menu.itemArray().iter().nth(*index as usize) {
                menu.performActionForItemAtIndex(menu.indexOfItem(&item));
                println!("chose {}", item.title());
            }
        },
        ("rowmenu", [row]) => {
            let Some(window) = app.front_window() else {
                return;
            };
            let id = window.rows.borrow()[*row as usize].id;
            let targets = match window.targets() {
                targets if targets.len() > 1 => targets,
                _ => vec![id],
            };
            let menu = window.sidebar.row_menu(app, &window, targets);
            let titles: Vec<_> = menu
                .itemArray()
                .iter()
                .map(|item| {
                    format!(
                        "{}{}",
                        item.title(),
                        if item.isEnabled() { "" } else { " (off)" }
                    )
                })
                .collect();
            println!("{titles:?}");
        },
        ("closewindow", _) => ns_window.performClose(None),
        ("hover", rows) => {
            if let Some(window) = app.front_window() {
                let row = rows.first().map(|row| *row as usize);
                window.sidebar.hover_for_test(row);
            }
            println!("hovered");
        },
        ("format", _) => {
            use crate::note_text::Format;
            let format = match rest.trim() {
                "bold" => Some(Format::Bold),
                "italic" => Some(Format::Italic),
                "strike" => Some(Format::Strike),
                "bullet" => Some(Format::Bullet),
                "todo" => Some(Format::Todo),
                _ => None,
            };
            if let (Some(window), Some(format)) = (app.front_window(), format) {
                window.format_note(format);
            }
            println!("formatted");
        },
        ("notecmd", _) => {
            // What a key such as Return does in the note: its command, through the delegate.
            if let Some(window) = app.front_window() {
                window.note_command_for_test(rest.trim());
            }
            println!("done");
        },
        ("notetick", [index]) => {
            if let Some(window) = app.front_window() {
                window.tick_note_for_test(*index as usize);
            }
            println!("ticked");
        },
        ("notemd", _) => {
            if let Some(window) = app.front_window() {
                println!("{:?}", window.note_markdown_for_test());
            }
        },
        ("selectnote", [from, length]) => {
            if let Some(window) = app.front_window() {
                window.select_note_text_for_test(*from as usize, *length as usize);
            }
            println!("selected");
        },
        ("card", _) => println!("{}", crate::preview::describe()),
        ("windowid", _) => println!("windowid {}", ns_window.windowNumber()),
        ("theme", _) => {
            // Choose a theme by name, or make a custom one from three colors.
            let words: Vec<&str> = rest.split_whitespace().collect();
            let rest = rest.trim().to_owned();
            app.change_settings(|settings| match words[..] {
                [background, foreground, accent] if background.starts_with('#') => {
                    settings.theme = linktree::theme::CUSTOM_THEME.to_owned();
                    settings.custom_theme = linktree::theme::CustomTheme {
                        background: background.to_owned(),
                        foreground: foreground.to_owned(),
                        accent: accent.to_owned(),
                    };
                },
                _ => settings.theme = rest,
            });
        },
        ("settingstab", [index, ..]) => {
            crate::settings::show_tab_for_test(app, *index as usize, rest.ends_with("editor"));
        },
        ("synctab", _) => crate::settings::show_sync(app),
        ("press", _) | ("read", _) => {
            // Press a button by its title, or print what the page of the app says.
            fn walk(view: &objc2_app_kit::NSView, look: &mut impl FnMut(&objc2_app_kit::NSView)) {
                look(view);
                for subview in view.subviews().iter().filter(|view| !view.isHidden()) {
                    walk(&subview, look);
                }
            }
            let (mut button, mut texts) = (None, Vec::new());
            if let Some(content) = ns_window.contentView() {
                walk(&content, &mut |view| {
                    if let Some(found) = view.downcast_ref::<NSButton>() {
                        let title = found.title().to_string();
                        if title == rest {
                            button = Some(found.retain());
                        }
                        let state = if found.isEnabled() { "" } else { " (off)" };
                        texts.push(format!("[{title}]{state}"));
                    } else if let Some(text) = view.downcast_ref::<objc2_app_kit::NSTextView>() {
                        // What is typed into fields, such as passwords, stays out of this.
                        if !text.isFieldEditor() {
                            texts.push(format!("{{{}}}", text.string()));
                        }
                    } else if let Some(field) = view.downcast_ref::<NSTextField>() {
                        // Passwords stay out of what a test prints.
                        texts.push(match field.isEditable() {
                            true => format!("<{} letters>", field.stringValue().length()),
                            false => field.stringValue().to_string(),
                        });
                    }
                });
            }
            match (command, button) {
                ("read", _) => println!("read {}", texts.join(" | ").replace('\n', " ")),
                // SAFETY: The action takes any sender.
                (_, Some(button)) if button.isEnabled() => unsafe { button.performClick(None) },
                (_, Some(_)) => println!("press off {rest}"),
                (_, None) => println!("press missing {rest}"),
            }
        },
        // As if another window got the keyboard, which needs the app to be in front.
        ("resignkey", _) => ns_window.resignKeyWindow(),
        ("typeinlist", _) => {
            // Put the cursor at the end of the list of sites in the settings.
            if !crate::settings::edit_list_for_test() {
                println!("no list");
            }
        },
        ("panelshot", _) => {
            // A dialog, or else the window.
            let sheet = ns_window.attachedSheet();
            let window = sheet.unwrap_or(ns_window);
            println!("shot {}", take_picture(&window, rest));
        },
        ("menu", _) => {
            // Perform a command by its name, whatever is in front.
            let command = linktree::Command::ALL
                .iter()
                .find(|command| command.name() == rest);
            match command {
                Some(command) => crate::menu::perform_command(app, *command),
                None => println!("unknown command"),
            }
        },
        ("viewshot", _) => {
            // Draws the native views, which also works for windows that cannot be seen.
            let bitmap = ns_window.contentView().and_then(|view| {
                let bitmap = view.bitmapImageRepForCachingDisplayInRect(view.bounds())?;
                view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &bitmap);
                Some(bitmap)
            });
            println!(
                "shot {}",
                bitmap.is_some_and(|bitmap| save_picture(&bitmap, rest))
            );
        },
        ("state", _) => print_state(app),
        ("playback", _) => {
            // What the button for media in the row of the selected page does.
            if let Some(page) = app.front_window().and_then(|window| window.current_page()) {
                page.toggle_playback();
            }
        },
        ("logins", _) => {
            let logins: Vec<_> = crate::passwords::saved(app)
                .iter()
                .map(|login| format!("{} {}", login.host, login.username))
                .collect();
            println!("logins {}", logins.join(", "));
        },
        ("tees", _) => {
            // Everything in the sidebar, in one line.
            let text = {
                let library = app.library.borrow();
                let tree = library.tree();
                let top = tree.children(None).to_vec();
                linktree::markdown::export(tree, &top)
            };
            println!("tees {text:?}");
        },
        ("row", _) => {
            // Change a row by its label: `delete|name|text|into LABEL|VALUE`.
            use linktree::{NodeKind, Place};
            let (what, rest) = rest.split_once(' ').unwrap_or_default();
            let (label, value) = rest.split_once('|').unwrap_or((rest, ""));
            let value = value.to_owned();
            let find = |label: &str| {
                let library = app.library.borrow();
                let tree = library.tree();
                let is_it = |id: &linktree::NodeId| {
                    tree.get(*id).is_some_and(|node| node.label() == label)
                };
                tree.all().into_iter().find(is_it)
            };
            let Some(id) = find(label) else {
                println!("row missing");
                return;
            };
            match what {
                "delete" => _ = app.edit(|library| library.delete(&[id])),
                "name" => _ = app.edit(|library| library.update(id, |node| node.name = value)),
                "text" => _ = app.edit(|library| {
                    library.update(id, |node| if node.kind == NodeKind::Note {
                        node.text = value;
                    })
                }),
                "into" => {
                    let place = Place {
                        parent: find(&value),
                        index: usize::MAX,
                    };
                    _ = app.edit(|library| library.move_to(&[id], place));
                },
                _ => {},
            }
            println!("row done");
        },
        ("vault", _) => println!("vault {}", crate::passwords::describe_for_test(app)),
        ("keep", _) => {
            // Save a login: `site username password`, one word each.
            let words: Vec<&str> = rest.split(' ').collect();
            if let [host, username, password] = words[..] {
                println!("keep {:?}", crate::passwords::keep(app, host, username, password));
            }
        },
        ("forget", _) => {
            if let Some((host, username)) = rest.split_once(' ') {
                let login = linktree::logins::SavedLogin {
                    host: host.to_owned(),
                    username: username.to_owned(),
                };
                crate::passwords::forget(app, &login);
            }
        },
        ("importpasswords", _) => {
            let text = std::fs::read_to_string(rest).unwrap_or_default();
            let logins = linktree::logins::logins_in_csv(&text);
            let (count, error) = crate::passwords::import(app, &logins);
            println!("imported {count} {error:?}");
        },
        ("keepinkeychain", _) => {
            // Keep a login as versions up to 1.3 did: `site username password`, one word each.
            let words: Vec<&str> = rest.split(' ').collect();
            if let [host, username, password] = words[..] {
                let result = security_framework::passwords::set_internet_password(
                    host,
                    None,
                    username,
                    "",
                    None,
                    security_framework_sys::keychain::SecProtocolType::HTTPS,
                    security_framework_sys::keychain::SecAuthenticationType::HTMLForm,
                    password.as_bytes(),
                );
                crate::passwords::list_for_test(app, host, username);
                println!("kept {result:?}");
            }
        },
        ("listlogin", _) => {
            // List a login as saved without keeping its password: `site username`.
            if let Some((host, username)) = rest.split_once(' ') {
                crate::passwords::list_for_test(app, host, username);
            }
        },
        ("forgetlogins", _) => {
            for login in crate::passwords::saved(app) {
                crate::passwords::forget(app, &login);
            }
        },
        ("importbookmarks", [index]) => crate::bookmark_import::import(*index as usize),
        ("browsers", _) => {
            let names: Vec<_> = crate::bookmark_import::browsers()
                .iter()
                .map(|browser| browser.name)
                .collect();
            println!("browsers {}", names.join(", "));
        },
        ("scrollfor", [milliseconds, delta]) => scroll_for(*milliseconds, *delta),

        ("quit", _) => ns_app.terminate(None),
        _ => println!("unknown command"),
    }
}

fn mouse(
    app: &NSApplication,
    window: &NSWindow,
    kind: NSEventType,
    x: f64,
    y: f64,
    flags: NSEventModifierFlags,
    clicks: isize,
) {
    let height = window.frame().size.height;
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        NSPoint::new(x, height - y),
        flags,
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        clicks,
        1.0,
    );
    let Some(event) = event else {
        return;
    };
    // The first click on a window in the background only brings it to the front. Tests have to
    // work while somebody uses another app, so give the click to the view directly.
    let view = window
        .contentView()
        .filter(|_| !app.isActive() || !window.isKeyWindow())
        .and_then(|view| view.hitTest(event.locationInWindow()));
    match (view, kind) {
        (Some(view), NSEventType::LeftMouseDown) => {
            if let Some(app) = App::get() &&
                let Some(browser) = app.window_for(window)
            {
                // Lists ignore the mouse altogether in this case.
                let table = &browser.sidebar.table;
                let point = table.convertPoint_fromView(event.locationInWindow(), None);
                let row = table.rowAtPoint(point);
                if view.isDescendantOf(table) && view.downcast_ref::<NSButton>().is_none() {
                    if let Ok(row) = usize::try_from(row) {
                        let extend = flags.contains(NSEventModifierFlags::Command);
                        let rows = NSIndexSet::indexSetWithIndex(row);
                        table.selectRowIndexes_byExtendingSelection(&rows, extend);
                        // What the list does on a real click.
                        if clicks == 1 && !extend {
                            let browser = browser.clone();
                            crate::run_loop::defer(move |app| browser.row_clicked(app, row));
                        }
                    }
                    return;
                }
            }
            // Other lists, such as the bookmark manager's, likewise.
            let mut ancestor = Some(view.clone());
            while let Some(current) = ancestor.clone() {
                if let Ok(table) = current.clone().downcast::<objc2_app_kit::NSTableView>() {
                    let point = table.convertPoint_fromView(event.locationInWindow(), None);
                    if let Ok(row) = usize::try_from(table.rowAtPoint(point)) {
                        let rows = NSIndexSet::indexSetWithIndex(row);
                        table.selectRowIndexes_byExtendingSelection(&rows, false);
                        if clicks == 2 &&
                            let Some(action) = table.doubleAction()
                        {
                            // SAFETY: The target understands its action.
                            unsafe { table.sendAction_to(Some(action), table.target().as_deref()) };
                        }
                    }
                    window.makeFirstResponder(Some(&table));
                    return;
                }
                // SAFETY: The superview is only used here.
                ancestor = unsafe { current.superview() };
            }
            // Text fields only start editing in the key window. Some, such as search fields, are
            // drawn by a view inside them.
            let mut ancestor = Some(view.clone());
            while let Some(current) = ancestor {
                if let Some(field) = current.downcast_ref::<NSTextField>() &&
                    field.isEditable()
                {
                    window.makeFirstResponder(Some(field));
                    return;
                }
                // SAFETY: The superview is only used here.
                ancestor = unsafe { current.superview() };
            }
            // Buttons in an app in the background do not act on clicks that are made up, so press
            // them as if the click were real.
            if let Some(button) = view.downcast_ref::<NSButton>() {
                // SAFETY: The sender is not used.
                unsafe { button.performClick(None) };
                return;
            }
            let is_page = view.downcast_ref::<PageView>().is_some();
            if !is_page {
                // Other views wait for the button to be released before they return.
                let up = NSEventType::LeftMouseUp;
                let up = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    up,
                    event.locationInWindow(),
                    flags,
                    event.timestamp(),
                    window.windowNumber(),
                    None,
                    0,
                    clicks,
                    1.0,
                );
                if let Some(up) = up {
                    app.postEvent_atStart(&up, true);
                }
            }
            view.mouseDown(&event);
        },
        (Some(view), NSEventType::LeftMouseUp) => view.mouseUp(&event),
        (Some(view), NSEventType::RightMouseDown) => view.rightMouseDown(&event),
        (Some(view), NSEventType::RightMouseUp) => view.rightMouseUp(&event),
        (Some(view), NSEventType::OtherMouseDown) => view.otherMouseDown(&event),
        (Some(view), NSEventType::OtherMouseUp) => view.otherMouseUp(&event),
        (Some(view), _) => view.mouseMoved(&event),
        _ => app.postEvent_atStart(&event, false),
    }
}

fn press(app: &NSApplication, window: &NSWindow, shortcut: &Shortcut) {
    let mut flags = NSEventModifierFlags::empty();
    flags.set(NSEventModifierFlags::Command, shortcut.main);
    flags.set(NSEventModifierFlags::Control, shortcut.control);
    flags.set(NSEventModifierFlags::Option, shortcut.option);
    flags.set(NSEventModifierFlags::Shift, shortcut.shift);
    let (text, code) = match shortcut.key.as_str() {
        "up" => ("\u{F700}", 0x7e),
        "down" => ("\u{F701}", 0x7d),
        "left" => ("\u{F702}", 0x7b),
        "right" => ("\u{F703}", 0x7c),
        key => (key, key_code(key)),
    };

    if text.starts_with('\u{F700}') || text.starts_with(['\u{F701}', '\u{F702}', '\u{F703}']) {
        flags |= NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;
    }
    let _ = (window, text);
    // Let the system work out the characters, as they depend on the modifiers in odd ways.
    for is_down in [true, false] {
        let event = CGEvent::new_keyboard_event(None, code, is_down);
        CGEvent::set_flags(event.as_deref(), CGEventFlags(flags.0 as u64));
        let event = event.and_then(|event| NSEvent::eventWithCGEvent(&event));
        if let Some(event) = event {
            app.postEvent_atStart(&event, false);
        }
    }
}

fn key(app: &NSApplication, window: &NSWindow, text: &str, code: u16, flags: NSEventModifierFlags) {
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::ZERO,
            flags,
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            &ui::string(text),
            &ui::string(text),
            false,
            code,
        );
        if let Some(event) = event {
            app.postEvent_atStart(&event, false);
        }
    }
}

/// The code of a key on an American keyboard.
fn key_code(key: &str) -> u16 {
    const KEYS: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.\0 `";
    KEYS.chars()
        .position(|other| key.starts_with(other))
        .unwrap_or(0xff) as u16
}

fn take_picture(window: &NSWindow, path: &str) -> bool {
    #[allow(deprecated)] // The replacement needs a permission, even for the app's own windows.
    let image = objc2_core_graphics::CGWindowListCreateImage(
        // SAFETY: The constant is always there.
        CGRect::new(
            objc2_core_foundation::CGPoint::new(f64::INFINITY, f64::INFINITY),
            objc2_core_foundation::CGSize::new(0.0, 0.0),
        ),
        CGWindowListOption::OptionIncludingWindow,
        window.windowNumber() as u32,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::NominalResolution,
    );
    let Some(image) = image else {
        return false;
    };
    let bitmap: Retained<NSBitmapImageRep> =
        NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
    save_picture(&bitmap, path)
}

fn save_picture(bitmap: &NSBitmapImageRep, path: &str) -> bool {
    // SAFETY: There are no properties.
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    data.is_some_and(|data| std::fs::write(path, data.to_vec()).is_ok())
}

fn print_state(app: &App) {
    for (number, window) in app.windows().iter().enumerate() {
        let frame = window.ns.frame();
        println!(
            "window {number} {}x{} page={} editing={} panel={:?}",
            frame.size.width,
            frame.size.height,
            !window.page_view.isHidden(),
            window.sidebar.is_editing(),
            window.panel.borrow().as_ref().map(|panel| panel.kind)
        );
        let (pane, page, sliding) = window.sidebar_frames();
        println!("sidebar {pane:?} page {page:?} sliding={sliding}");
        let library = window.library.borrow();
        for row in window.rows.borrow().iter() {
            let Some(node) = library.tree().get(row.id) else {
                continue;
            };
            let page = window.page(row.id);
            println!(
                "{}{}{} {:?} {}{} <{}>{}{}",
                match window.selected.get() == Some(row.id) {
                    true => "> ",
                    false => "  ",
                },
                "    ".repeat(row.depth),
                match (row.has_children, row.is_expanded) {
                    (true, true) => "v",
                    (true, false) => ">",
                    _ => "-",
                },
                node.kind,
                node.emoji,
                node.label(),
                node.url,
                match &page {
                    Some(page) if page.is_loading.get() => " loading",
                    Some(page) if page.playback.get() == Playback::Playing => " awake playing",
                    Some(page) if page.playback.get() == Playback::Paused => " awake paused",
                    Some(_) => " awake",
                    None => "",
                },
                match node.is_locked() {
                    true => " locked",
                    false => "",
                },
            );
        }
    }
    println!("end");
}

/// Scroll the page in front by `delta` pixels every 1/120 s, as a trackpad does, for a while.
fn scroll_for(milliseconds: f64, delta: f64) {
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f64() * 1000.0 < milliseconds {
            defer_from_any_thread(move |app| {
                if let Some(window) = app.front_window() {
                    window.scroll_page_for_test(delta);
                }
            });
            std::thread::sleep(std::time::Duration::from_micros(8333));
        }
        println!("scrolled");
    });
}
