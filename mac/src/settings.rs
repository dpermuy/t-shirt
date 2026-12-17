/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The settings window.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use linktree::{Command, SEARCH_ENGINES, Shortcut, Shortcuts};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSButtonType, NSColor, NSControlStateValueOn, NSEvent,
    NSEventMask, NSEventModifierFlags, NSFont, NSPopUpButton, NSScrollView, NSTextDelegate,
    NSTextView, NSTextViewDelegate, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSObject, ns_string};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};

const WIDTH: f64 = 560.0;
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

define_class!(
    /// Saves the excluded sites when they change.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSSettingsController"]
    #[ivars = Retained<NSTextView>]
    struct SettingsController;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for SettingsController {}

    // SAFETY: The method has the right signature.
    unsafe impl NSTextDelegate for SettingsController {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _: &NSNotification) {
            let sites: Vec<_> = self
                .ivars()
                .string()
                .to_string()
                .lines()
                .map(|line| line.trim().to_owned())
                .filter(|line| !line.is_empty())
                .collect();
            defer(move |app| app.change_settings(|settings| settings.excluded_sites = sites));
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSTextViewDelegate for SettingsController {}
);

pub fn show(app: &App) {
    app.show_panel_window("settings", || create(app));
}

fn create(app: &App) -> Retained<NSWindow> {
    let mtm = app.mtm;
    let settings = app.settings();
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
    // SAFETY: The window is not released when it closes.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, WIDTH, 620.0),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(ns_string!("Settings"));

    let view = LayoutView::new(mtm);
    let mut top = 16.0;
    let heading = |text: &str, top: f64| {
        let label = ui::label(text, 13.0, mtm);
        label.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        label.setFrame(rect(LEFT, top, WIDTH - 2.0 * LEFT, 18.0));
        view.addSubview(&label);
    };
    let text = |text: &str, top: f64| {
        let label = ui::label(text, 12.0, mtm);
        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label.setFrame(rect(LEFT, top, WIDTH - 2.0 * LEFT, 16.0));
        view.addSubview(&label);
    };
    let name = |text: &str, top: f64| {
        let label = ui::label(text, 13.0, mtm);
        label.setFrame(rect(LEFT, top, 220.0, 18.0));
        view.addSubview(&label);
    };

    name("Search with", top + 4.0);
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
    engines.setFrame(rect(250.0, top, 180.0, 26.0));
    view.addSubview(&engines);
    top += 34.0;

    name("Pages that stay loaded", top + 4.0);
    let awake = NSPopUpButton::new(mtm);
    for count in [2, 4, 8, 16, 32] {
        awake.addItemWithTitle(&ui::string(&count.to_string()));
    }
    awake.selectItemWithTitle(&ui::string(&settings.awake_pages.to_string()));
    awake.setToolTip(Some(ns_string!(
        "Other pages sleep to save memory. They load again when you select them."
    )));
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
    awake.setFrame(rect(250.0, top, 80.0, 26.0));
    view.addSubview(&awake);
    top += 34.0;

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
    view.addSubview(&title_bar);
    top += 36.0;

    heading("Sites that open links in the same Tee", top);
    text(
        "One per line. Use *.example.com to include everything under a site.",
        top + 20.0,
    );
    let scroll = NSTextView::scrollableTextView(mtm);
    let sites = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("This is what the method is for");
    sites.setRichText(false);
    sites.setAutomaticTextReplacementEnabled(false);
    sites.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.0)));
    sites.setString(&ui::string(&settings.excluded_sites.join("\n")));
    let controller = SettingsController::alloc(mtm).set_ivars(sites.clone());
    // SAFETY: This is the right signature for `init`.
    let controller: Retained<SettingsController> = unsafe { msg_send![super(controller), init] };
    sites.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    scroll.setFrame(rect(LEFT, top + 42.0, WIDTH - 2.0 * LEFT, 110.0));
    view.addSubview(&scroll);
    top += 168.0;

    heading("Keyboard shortcuts", top);
    text(
        "Click a shortcut to change it, then press the new keys. Delete removes it.",
        top + 20.0,
    );
    let reset = ui::text_button("Use Defaults", mtm, move |_| {
        // The text view does not keep its delegate, so this closure does.
        let _ = &controller;
        defer(|app| {
            app.change_settings(|settings| settings.shortcuts.clear());
            rebuild(app);
        });
    });
    reset.setFrame(rect(WIDTH - LEFT - 118.0, top - 6.0, 124.0, 28.0));
    view.addSubview(&reset);
    top += 44.0;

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
        button.setFrame(rect(WIDTH - 2.0 * LEFT - 170.0, row, 150.0, 28.0));
        list.addSubview(&button);
        row += ROW;
    }
    list.setFrame(rect(0.0, 0.0, WIDTH - 2.0 * LEFT - 4.0, row + 4.0));
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setDocumentView(Some(&list));
    scroll.setFrame(rect(LEFT, top, WIDTH - 2.0 * LEFT, 620.0 - top - 20.0));
    view.addSubview(&scroll);

    window.setContentView(Some(&view));
    window
}

/// Show the settings again after something changed all of them.
fn rebuild(app: &App) {
    let mut panels = app.panels.borrow_mut();
    let Some(index) = panels.iter().position(|(name, _)| *name == "settings") else {
        return;
    };
    let (_, old) = panels.remove(index);
    drop(panels);
    let frame = old.frame();
    old.close();
    let window = create(app);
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
                    rebuild(app);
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
