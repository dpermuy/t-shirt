/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What can be opened at the bottom of the sidebar: find in page, downloads and history.

use std::cell::RefCell;
use std::rc::Rc;

use linktree::{Command, DownloadState};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSColor, NSScrollView, NSSearchField, NSTextField, NSWorkspace,
};
use objc2_foundation::{NSArray, NSDate, NSDateFormatter, NSDateFormatterStyle, NSURL, ns_string};
use servo::JSValue;
use url::Url;

use crate::app::App;
use crate::run_loop::{defer, wake};
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

const FIND_HEIGHT: f64 = 68.0;
const LIST_HEIGHT: f64 = 260.0;
const ITEM_HEIGHT: f64 = 36.0;
const MAX_VISITS: usize = 300;

/// Selects a match, and returns its number and how many there are.
const FIND_SCRIPT: &str = include_str!("find.js");

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelKind {
    Find,
    Downloads,
    History,
}

pub struct Panel {
    pub kind: PanelKind,
    content: Content,
}

enum Content {
    Find {
        field: Retained<NSSearchField>,
        count: Retained<NSTextField>,
        /// The number of the current match, and the text that it was found with.
        current: Rc<RefCell<(i64, String)>>,
    },
    List {
        list: Retained<LayoutView>,
        scroll: Retained<NSScrollView>,
    },
}

thread_local! {
    /// What was searched for last, in any page.
    static SEARCHED: RefCell<String> = const { RefCell::new(String::new()) };
}

fn command_button(
    symbol: &str,
    help: &str,
    command: Command,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    ui::icon_button(symbol, help, mtm, move |_| {
        defer(move |app| crate::menu::perform_command(app, command));
    })
}

impl Panel {
    fn new(kind: PanelKind, view: &LayoutView, mtm: MainThreadMarker) -> Self {
        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Separator);
        view.addSubview(&line);
        let (title, close) = match kind {
            PanelKind::Find => ("Find in Page", Command::ToggleFind),
            PanelKind::Downloads => ("Downloads", Command::ToggleDownloads),
            PanelKind::History => ("History", Command::ToggleHistory),
        };
        let title = ui::label(title, 11.0, mtm);
        title.setFont(Some(&crate::ui::bold_font(11.0)));
        title.setTextColor(Some(&NSColor::secondaryLabelColor()));
        view.addSubview(&title);
        let close = command_button("xmark", "Close", close, mtm);
        view.addSubview(&close);

        if kind == PanelKind::Find {
            let field = NSSearchField::new(mtm);
            field.setStringValue(&ui::string(&SEARCHED.with_borrow(Clone::clone)));
            ui::on_action(&field, |_| {
                defer(|app| crate::menu::perform_command(app, Command::FindNext));
            });
            field.setSendsWholeSearchString(true);
            let count = ui::label("", 11.0, mtm);
            count.setTextColor(Some(&NSColor::secondaryLabelColor()));
            let previous = command_button("chevron.up", "Previous", Command::FindPrevious, mtm);
            let next = command_button("chevron.down", "Next", Command::FindNext, mtm);
            view.addSubview(&field);
            view.addSubview(&count);
            view.addSubview(&previous);
            view.addSubview(&next);
            let (field_, count_) = (field.clone(), count.clone());
            view.set_layout(move |view| {
                let width = view.frame().size.width;
                line.setFrame(rect(0.0, 0.0, width, 1.0));
                title.setFrame(rect(14.0, 9.0, 90.0, 15.0));
                count_.setFrame(rect(104.0, 9.0, width - 144.0, 15.0));
                close.setFrame(rect(width - 32.0, 5.0, 22.0, 22.0));
                field_.setFrame(rect(12.0, 34.0, width - 76.0, 24.0));
                previous.setFrame(rect(width - 58.0, 34.0, 24.0, 24.0));
                next.setFrame(rect(width - 34.0, 34.0, 24.0, 24.0));
            });
            let content = Content::Find {
                field,
                count,
                current: Rc::default(),
            };
            return Self { kind, content };
        }

        let clear = ui::icon_button("trash", "Clear List", mtm, move |_| {
            defer(move |app| match kind {
                PanelKind::Downloads => {
                    app.with_store(|store| store.clear_downloads());
                    for window in app.windows() {
                        window.refresh_downloads(app);
                    }
                },
                _ => clear_history(app),
            });
        });
        view.addSubview(&clear);
        let folder = ui::icon_button("folder", "Open Downloads Folder", mtm, |_| {
            let directory = crate::downloads::directory();
            let url = NSURL::fileURLWithPath(&ui::string(&directory.to_string_lossy()));
            NSWorkspace::sharedWorkspace().openURL(&url);
        });
        folder.setHidden(kind != PanelKind::Downloads);
        view.addSubview(&folder);
        let list = LayoutView::new(mtm);
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&list));
        view.addSubview(&scroll);
        let (list_, scroll_) = (list.clone(), scroll.clone());
        view.set_layout(move |view| {
            let size = view.frame().size;
            line.setFrame(rect(0.0, 0.0, size.width, 1.0));
            title.setFrame(rect(14.0, 9.0, size.width - 100.0, 15.0));
            close.setFrame(rect(size.width - 32.0, 5.0, 22.0, 22.0));
            clear.setFrame(rect(size.width - 56.0, 5.0, 22.0, 22.0));
            folder.setFrame(rect(size.width - 80.0, 5.0, 22.0, 22.0));
            scroll_.setFrame(rect(0.0, 30.0, size.width, size.height - 30.0));
            let height = list_.frame().size.height;
            list_.setFrame(rect(0.0, 0.0, size.width, height));
        });
        Self {
            kind,
            content: Content::List { list, scroll },
        }
    }
}

fn clear_history(app: &App) {
    let window = app.front_window();
    ui::alert(
        window.as_ref().map(|window| &*window.ns),
        "Clear your history?",
        "This cannot be undone. Your Tees stay as they are.",
        &["Clear History", "Cancel"],
        None,
        app.mtm,
        |button| {
            if button == 0 {
                defer(|app| {
                    app.with_store(|store| store.clear_visits());
                    for window in app.windows() {
                        window.refresh_history(app);
                    }
                });
            }
        },
    );
}

type OpenItem = Box<dyn Fn(&App, &Rc<BrowserWindow>)>;
type RemoveItem = Box<dyn Fn(&App)>;

/// A line in a list, with buttons at its end that show on top of it.
struct Item {
    title: String,
    detail: String,
    /// Draws attention to something that went wrong.
    is_problem: bool,
    open: OpenItem,
    remove: Option<RemoveItem>,
}

fn show_items(
    window: &Rc<BrowserWindow>,
    list: &LayoutView,
    scroll: &NSScrollView,
    items: Vec<Item>,
    empty: &str,
    mtm: MainThreadMarker,
) {
    for view in list.subviews() {
        view.removeFromSuperview();
    }
    let mut rows = Vec::new();
    if items.is_empty() {
        let label = ui::label(empty, 12.0, mtm);
        label.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        list.addSubview(&label);
        label.setFrame(rect(14.0, 8.0, 200.0, 16.0));
    }
    let height = items.len().max(1) as f64 * ITEM_HEIGHT;
    for item in items {
        let title = ui::label(&item.title, 12.0, mtm);
        let detail = ui::label(&item.detail, 10.5, mtm);
        let color = match item.is_problem {
            true => NSColor::systemRedColor(),
            false => NSColor::secondaryLabelColor(),
        };
        detail.setTextColor(Some(&color));
        let button = NSButton::new(mtm);
        button.setTransparent(true);
        button.setToolTip(Some(&ui::string(&item.title)));
        button.setTitle(&ui::string(&item.title));
        let (open, weak) = (Rc::new(item.open), Rc::downgrade(window));
        ui::on_action(&button, move |_| {
            let (open, weak) = (open.clone(), weak.clone());
            defer(move |app| {
                if let Some(window) = weak.upgrade() {
                    open(app, &window);
                }
            });
        });
        list.addSubview(&title);
        list.addSubview(&detail);
        list.addSubview(&button);
        let remove = item.remove.map(|remove| {
            let remove = Rc::new(remove);
            let button = ui::icon_button("xmark", "Remove", mtm, move |_| {
                let remove = remove.clone();
                defer(move |app| remove(app));
            });
            list.addSubview(&button);
            button
        });
        rows.push((title, detail, button, remove));
    }
    list.set_layout(move |view| {
        let width = view.frame().size.width;
        for (index, (title, detail, button, remove)) in rows.iter().enumerate() {
            let top = index as f64 * ITEM_HEIGHT;
            let space = match remove {
                Some(_) => 48.0,
                None => 28.0,
            };
            title.setFrame(rect(14.0, top + 2.0, width - space, 16.0));
            detail.setFrame(rect(14.0, top + 18.0, width - space, 14.0));
            button.setFrame(rect(0.0, top, width - space + 14.0, ITEM_HEIGHT));
            if let Some(remove) = remove {
                remove.setFrame(rect(width - 32.0, top + 7.0, 22.0, 22.0));
            }
        }
    });
    let width = scroll.contentSize().width;
    list.setFrame(rect(0.0, 0.0, width, height));
}

impl BrowserWindow {
    pub fn toggle_panel(self: &Rc<Self>, app: &App, kind: PanelKind) {
        let is_open = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.kind == kind);
        match is_open {
            true => self.close_panel(),
            false => self.open_panel(app, kind),
        }
    }

    fn close_panel(&self) {
        self.panel.take();
        for view in self.sidebar.panel.subviews() {
            view.removeFromSuperview();
        }
        self.sidebar.panel.set_layout(|_| {});
        self.sidebar.panel_height.set(0.0);
        self.sidebar.mark_open_panel(None);
        self.sidebar.view.place_subviews();
        self.focus_content();
    }

    pub fn open_panel(self: &Rc<Self>, app: &App, kind: PanelKind) {
        self.need_sidebar(app);
        let is_open = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.kind == kind);
        if !is_open {
            self.close_panel();
            self.sidebar.panel_height.set(match kind {
                PanelKind::Find => FIND_HEIGHT,
                _ => LIST_HEIGHT,
            });
            let panel = Panel::new(kind, &self.sidebar.panel, app.mtm);
            *self.panel.borrow_mut() = Some(panel);
            self.sidebar.mark_open_panel(match kind {
                PanelKind::Find => None,
                PanelKind::Downloads => Some(Command::ToggleDownloads),
                PanelKind::History => Some(Command::ToggleHistory),
            });
            self.sidebar.view.place_subviews();
        }
        match kind {
            PanelKind::Find => {
                if let Some(Panel {
                    content: Content::Find { field, .. },
                    ..
                }) = &*self.panel.borrow()
                {
                    // SAFETY: The sender is not used.
                    unsafe { field.selectText(None) };
                }
            },
            PanelKind::Downloads => self.refresh_downloads(app),
            PanelKind::History => self.refresh_history(app),
        }
    }

    /// Show that a download started, unless the user is finding something on the page.
    pub fn show_downloads(self: &Rc<Self>, app: &App) {
        let is_finding = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.kind == PanelKind::Find);
        if !is_finding {
            self.open_panel(app, PanelKind::Downloads);
        }
    }

    fn list(&self, kind: PanelKind) -> Option<(Retained<LayoutView>, Retained<NSScrollView>)> {
        match &*self.panel.borrow() {
            Some(Panel {
                kind: open,
                content: Content::List { list, scroll },
            }) if *open == kind => Some((list.clone(), scroll.clone())),
            _ => None,
        }
    }

    pub fn refresh_downloads(self: &Rc<Self>, app: &App) {
        let Some((list, scroll)) = self.list(PanelKind::Downloads) else {
            return;
        };
        let downloads = app.with_store(|store| store.downloads());
        let items = downloads
            .into_iter()
            .map(|download| {
                let id = download.id;
                let detail = match download.state {
                    DownloadState::Running => app
                        .downloads
                        .progress(id)
                        .unwrap_or_else(|| "Starting".to_owned()),
                    DownloadState::Finished => "Done".to_owned(),
                    DownloadState::Failed => "Not finished".to_owned(),
                };
                let path = download.path.clone();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                Item {
                    title: name.into_owned(),
                    detail,
                    is_problem: download.state == DownloadState::Failed,
                    open: Box::new(move |_, _| {
                        // Files are only shown, so that nothing runs by accident.
                        let url = NSURL::fileURLWithPath(&ui::string(&path.to_string_lossy()));
                        if path.exists() {
                            NSWorkspace::sharedWorkspace()
                                .activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
                        }
                    }),
                    remove: Some(Box::new(move |app| app.downloads.remove(app, id))),
                }
            })
            .collect();
        show_items(self, &list, &scroll, items, "No downloads", app.mtm);
    }

    pub fn refresh_history(self: &Rc<Self>, app: &App) {
        let Some((list, scroll)) = self.list(PanelKind::History) else {
            return;
        };
        let formatter = NSDateFormatter::new();
        formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
        formatter.setTimeStyle(NSDateFormatterStyle::ShortStyle);
        formatter.setDoesRelativeDateFormatting(true);
        let visits = app.with_store(|store| store.visits(MAX_VISITS));
        let items = visits
            .into_iter()
            .map(|visit| {
                let date = NSDate::dateWithTimeIntervalSince1970(visit.time as f64);
                let host = Url::parse(&visit.url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_default();
                let url = visit.url.clone();
                Item {
                    title: match visit.title.is_empty() {
                        true => visit.url,
                        false => visit.title,
                    },
                    detail: format!("{}  {host}", formatter.stringFromDate(&date)),
                    is_problem: false,
                    open: Box::new(move |app, window| window.open_new(app, &url)),
                    remove: None,
                }
            })
            .collect();
        show_items(self, &list, &scroll, items, "No history", app.mtm);
    }

    /// Go to another match.
    pub fn find(self: &Rc<Self>, app: &App, step: i64) {
        let Some(page) = self.current_page() else {
            return;
        };
        if !matches!(&*self.panel.borrow(), Some(panel) if panel.kind == PanelKind::Find) {
            self.open_panel(app, PanelKind::Find);
        }
        let (text, count, current) = match &*self.panel.borrow() {
            Some(Panel {
                content:
                    Content::Find {
                        field,
                        count,
                        current,
                    },
                ..
            }) => (
                field.stringValue().to_string(),
                count.clone(),
                current.clone(),
            ),
            _ => return,
        };
        SEARCHED.set(text.clone());
        if text.is_empty() {
            count.setStringValue(ns_string!(""));
            return;
        }
        // The page is part of it, so that every page starts at its first match.
        let search = format!("{:?} {text}", page.webview.id());
        let wanted = match &*current.borrow() {
            (index, last) if *last == search => index + step,
            _ if step < 0 => -1,
            _ => 0,
        };
        let arguments = serde_json::to_string(&(&text, wanted)).unwrap_or_default();
        let script = format!("({FIND_SCRIPT})(...{arguments})");
        page.webview.evaluate_javascript(script, move |result| {
            // The page could have replaced what the script uses, so take nothing for granted.
            let numbers: Vec<_> = match result {
                Ok(JSValue::Array(values)) => values
                    .iter()
                    .filter_map(|value| match value {
                        JSValue::Number(number) => Some(*number as i64),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            defer(move |_| {
                let (index, total) = match numbers[..] {
                    [index, total] if total > 0 => (index, total),
                    _ => (0, 0),
                };
                count.setStringValue(&ui::string(&match total {
                    0 => "Nothing found".to_owned(),
                    _ => format!("{} of {total}", index + 1),
                }));
                *current.borrow_mut() = (index, search);
            });
        });
        wake();
    }
}
