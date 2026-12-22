/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The start page: what a Tee without an address shows, and new windows unless the settings
//! name a page. The name, a field to search or type an address, some bookmarks and the pages
//! visited last, in the colors of the theme and ABC Areal Semi Mono.

use std::cell::RefCell;
use std::rc::Rc;

use linktree::start::{self, Link};
use linktree::{Command, Shortcuts};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSFocusRingType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSParagraphStyleAttributeName, NSTextField, NSView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSMutableAttributedString, NSString};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

/// How many bookmarks and recent pages are listed.
const LINKS: usize = 6;
/// The widest the column of the page gets.
const WIDTH: f64 = 640.0;
const LINK_HEIGHT: f64 = 44.0;

pub struct StartView {
    pub view: Retained<LayoutView>,
    pub search: Retained<NSTextField>,
    lists: Rc<RefCell<Lists>>,
    shortcuts: Retained<NSTextField>,
}

/// The parts that change with the bookmarks and history.
#[derive(Default)]
struct Lists {
    bookmarks: Vec<Retained<NSButton>>,
    recent: Vec<Retained<NSButton>>,
    headers: Vec<Retained<NSTextField>>,
}

impl StartView {
    pub fn new(mtm: MainThreadMarker) -> StartView {
        let view = LayoutView::new(mtm);
        view.setHidden(true);

        let name = NSTextField::labelWithString(&ui::string("t-shirt"), mtm);
        name.setFont(Some(&ui::display_font(64.0, 0.23)));
        name.setTextColor(Some(&crate::theme::foreground()));
        view.addSubview(&name);

        let search = NSTextField::new(mtm);
        search.setBordered(false);
        search.setBezeled(false);
        search.setDrawsBackground(false);
        search.setFocusRingType(NSFocusRingType::None);
        search.setFont(Some(&ui::display_font(18.0, 0.0)));
        search.setTextColor(Some(&crate::theme::foreground()));
        ui::on_action(&search, |sender| {
            let Some(field) = sender.downcast_ref::<NSTextField>() else {
                return;
            };
            let text = field.stringValue().to_string();
            if text.trim().is_empty() {
                return;
            }
            field.setStringValue(&ui::string(""));
            let ns_window = field.window();
            defer(move |app| {
                if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) {
                    window.go_from_start(app, &text);
                }
            });
        });
        view.addSubview(&search);

        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Custom);
        line.setBorderWidth(0.0);
        line.setFillColor(&crate::theme::tertiary());
        view.addSubview(&line);

        let shortcuts = NSTextField::labelWithString(&ui::string(""), mtm);
        shortcuts.setFont(Some(&ui::display_font(12.0, 0.0)));
        shortcuts.setTextColor(Some(&crate::theme::secondary()));
        view.addSubview(&shortcuts);

        let lists = Rc::new(RefCell::new(Lists::default()));
        {
            let (search, lists, shortcuts) = (search.clone(), lists.clone(), shortcuts.clone());
            view.set_layout(move |view| {
                let size = view.frame().size;
                let width = (size.width - 96.0).clamp(0.0, WIDTH);
                let left = ((size.width - width) / 2.0).round();
                let top = (size.height * 0.16).clamp(40.0, 140.0).round();
                name.setFrame(rect(left - 3.0, top, width, 80.0));
                search.setFrame(rect(left, top + 112.0, width, 26.0));
                line.setFrame(rect(left, top + 144.0, width, 1.0));
                let lists = lists.borrow();
                let column = ((width - 40.0) / 2.0).floor();
                let below = top + 192.0;
                let mut bottom = below;
                for (index, header) in lists.headers.iter().enumerate() {
                    let x = left + index as f64 * (column + 40.0);
                    header.setFrame(rect(x, below, column, 18.0));
                }
                for (index, links) in [&lists.bookmarks, &lists.recent].into_iter().enumerate() {
                    let x = left + index as f64 * (column + 40.0);
                    for (row, link) in links.iter().enumerate() {
                        let y = below + 32.0 + row as f64 * LINK_HEIGHT;
                        link.setFrame(rect(x, y, column, LINK_HEIGHT - 6.0));
                        bottom = bottom.max(y + LINK_HEIGHT);
                    }
                }
                let line_top = size.height - 44.0;
                shortcuts.setHidden(line_top < bottom + 24.0);
                shortcuts.setFrame(rect(left, line_top, width, 16.0));
            });
        }
        StartView {
            view,
            search,
            lists,
            shortcuts,
        }
    }

    /// Show the bookmarks, history, search engine and shortcuts as they are now.
    pub fn update(&self, app: &App, window: &Rc<BrowserWindow>) {
        let mtm = app.mtm;
        let (engine, bookmarks, shortcut_line) = {
            let library = window.library.borrow();
            let settings = library.settings();
            let shortcuts = Shortcuts(settings);
            let line: Vec<String> = [
                (Command::NewTee, "New Tee"),
                (Command::EditLink, "Address"),
                (Command::ToggleHistory, "History"),
            ]
            .into_iter()
            .filter_map(|(command, title)| {
                Some(format!("{}  {title}", shortcuts.get(command)?.symbols()))
            })
            .collect();
            (
                settings.search_engine.clone(),
                start::bookmarks(library.tree(), LINKS),
                line.join("      "),
            )
        };
        let recent = match window.is_private {
            true => Vec::new(),
            false => start::recent(&app.with_store(|store| store.visits(200)), LINKS),
        };
        let placeholder = styled(
            &format!("Search {engine} or enter address"),
            &ui::display_font(18.0, 0.0),
            &crate::theme::secondary(),
        );
        self.search
            .setPlaceholderAttributedString(Some(&placeholder));
        self.shortcuts.setStringValue(&ui::string(&shortcut_line));

        let mut lists = self.lists.borrow_mut();
        let Lists {
            bookmarks: old_bookmarks,
            recent: old_recent,
            headers: old_headers,
        } = std::mem::take(&mut *lists);
        for old in old_bookmarks.iter().chain(&old_recent) {
            old.removeFromSuperview();
        }
        for old in old_headers {
            old.removeFromSuperview();
        }
        let sections = [
            // Bookmarks are listed here even when the sidebar leaves them out.
            ("Bookmarks", bookmarks),
            ("Recent", recent),
        ];
        for (index, (title, links)) in sections.into_iter().enumerate() {
            if links.is_empty() {
                continue;
            }
            let header = NSTextField::labelWithString(&ui::string(title), mtm);
            header.setFont(Some(&ui::display_font(13.0, 0.23)));
            header.setTextColor(Some(&crate::theme::foreground()));
            self.view.addSubview(&header);
            let buttons: Vec<_> = links
                .into_iter()
                .map(|link| link_button(link, mtm))
                .collect();
            for button in &buttons {
                self.view.addSubview(button);
            }
            // A missing list leaves its column empty, so that the other stays where it is.
            while lists.headers.len() < index {
                let spacer = NSTextField::labelWithString(&ui::string(""), mtm);
                self.view.addSubview(&spacer);
                lists.headers.push(spacer);
            }
            lists.headers.push(header);
            match index {
                0 => lists.bookmarks = buttons,
                _ => lists.recent = buttons,
            }
        }
        drop(lists);
        self.view.place_subviews();
    }
}

/// A link to a page: its title, and its site below in the dimmer color.
fn link_button(link: Link, mtm: MainThreadMarker) -> Retained<NSButton> {
    let button = NSButton::new(mtm);
    button.setBordered(false);
    let title = NSMutableAttributedString::new();
    title.appendAttributedString(&styled(
        &link.title,
        &ui::display_font(14.0, 0.0),
        &crate::theme::foreground(),
    ));
    title.appendAttributedString(&styled(
        &format!("\n{}", link.site),
        &ui::display_font(12.0, 0.0),
        &crate::theme::secondary(),
    ));
    button.setAttributedTitle(&title);
    button.setAlignment(objc2_app_kit::NSTextAlignment::Left);
    button.setToolTip(Some(&ui::string(&link.url)));
    let url = link.url;
    ui::on_action(&button, move |sender| {
        let ns_window = sender
            .downcast_ref::<NSView>()
            .and_then(|view| view.window());
        let url = url.clone();
        defer(move |app| {
            if let Some(window) = ns_window.and_then(|ns| app.window_for(&ns)) {
                window.go_from_start(app, &url);
            }
        });
    });
    button
}

fn styled(
    text: &str,
    font: &NSFont,
    color: &objc2_app_kit::NSColor,
) -> Retained<NSAttributedString> {
    let paragraph = objc2_app_kit::NSMutableParagraphStyle::new();
    paragraph.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    paragraph.setLineSpacing(2.0);
    // SAFETY: The keys are constants, and the values have the types that they need.
    unsafe {
        NSAttributedString::new_with_attributes(
            &ui::string(text),
            &NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
                &[
                    NSFontAttributeName,
                    NSForegroundColorAttributeName,
                    NSParagraphStyleAttributeName,
                ],
                &[font as &AnyObject, color as &AnyObject, &paragraph],
            ),
        )
    }
}
