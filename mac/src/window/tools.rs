/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The app's own pages, which show in the page area in place of the chosen Tee: the settings, the
//! saved passwords and importing Tees. Choosing a Tee closes them.

use std::rc::Rc;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use super::BrowserWindow;
use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolKind {
    Settings,
    Passwords,
    Import,
}

impl ToolKind {
    fn title(self) -> &'static str {
        match self {
            ToolKind::Settings => "Settings",
            ToolKind::Passwords => "Passwords",
            ToolKind::Import => "Import Tees",
        }
    }

    /// What to do once the page is closed.
    fn closed(self) {
        match self {
            ToolKind::Settings => crate::settings::closed(),
            ToolKind::Passwords => crate::password_manager::closed(),
            ToolKind::Import => {},
        }
    }
}

/// What a page of the app shows.
pub struct Tool {
    pub body: Retained<LayoutView>,
    /// How wide the column in the middle is, for a page that does not use the whole width.
    pub column: Option<f64>,
    /// What gets the keyboard.
    pub focus: Option<Retained<NSView>>,
}

pub(super) struct OpenTool {
    pub kind: ToolKind,
    pub view: Retained<LayoutView>,
}

/// The height of the line with the title and the button that closes the page.
const HEADER: f64 = 82.0;
const MARGIN: f64 = 32.0;

/// Show a page of the app in the front window. Each is open once at most: opened again, it shows
/// where it is, or moves from another window to the front one.
pub fn show(
    app: &App,
    kind: ToolKind,
    make: impl FnOnce(&App, &Rc<BrowserWindow>) -> Tool,
) {
    let window = match app.front_window() {
        Some(window) => window,
        None => app.open_window(Default::default()),
    };
    window.ns.makeKeyAndOrderFront(None);
    if window.tool_kind() == Some(kind) {
        return;
    }
    if let Some(other) = app
        .windows()
        .into_iter()
        .find(|other| other.tool_kind() == Some(kind))
    {
        other.close_tool(app);
    }
    window.drop_tool();
    let tool = make(app, &window);
    window.open_tool(app, kind, tool);
}

impl BrowserWindow {
    pub fn tool_kind(&self) -> Option<ToolKind> {
        self.tool.borrow().as_ref().map(|tool| tool.kind)
    }

    pub(super) fn tool_title(&self) -> Option<&'static str> {
        self.tool_kind().map(ToolKind::title)
    }

    fn open_tool(self: &Rc<Self>, app: &App, kind: ToolKind, tool: Tool) {
        let mtm = app.mtm;
        self.sidebar.finish_editing(app, self, false);
        self.save_note(app);
        let view = LayoutView::new(mtm);
        let title = ui::label(kind.title(), 26.0, mtm);
        title.setFont(Some(&ui::display_font(26.0, 0.23)));
        title.setTextColor(Some(&crate::theme::display()));
        let weak = Rc::downgrade(self);
        let close = ui::icon_button("xmark", "Close", mtm, move |_| {
            let weak = weak.clone();
            defer(move |app| {
                if let Some(window) = weak.upgrade() {
                    window.close_tool(app);
                }
            });
        });
        view.addSubview(&tool.body);
        view.addSubview(&title);
        view.addSubview(&close);
        let body = tool.body.clone();
        view.set_layout(move |view| {
            let size = view.frame().size;
            let left = tool
                .column
                .map_or(MARGIN, |column| ((size.width - column) / 2.0).round())
                .max(MARGIN.min(size.width / 2.0));
            title.setFrame(rect(left, 28.0, (size.width - 2.0 * left).max(0.0), 34.0));
            close.setFrame(rect(size.width - 44.0, 20.0, 24.0, 24.0));
            body.setFrame(rect(
                0.0,
                HEADER,
                size.width,
                (size.height - HEADER).max(0.0),
            ));
        });
        view.setHidden(true);
        self.card.addSubview(&view);
        *self.tool.borrow_mut() = Some(OpenTool { kind, view });
        self.apply_theme(app);
        self.content.place_subviews();
        self.show_content(app);
        self.ns.makeFirstResponder(tool.focus.as_deref().map(|view| &**view));
    }

    /// Take the open page of the app away, without showing something else yet.
    pub fn drop_tool(&self) {
        let tool = self.tool.borrow_mut().take();
        if let Some(tool) = tool {
            tool.view.removeFromSuperview();
            tool.kind.closed();
        }
    }

    /// Close the open page of the app, and show the chosen Tee again. Returns whether there was
    /// one.
    pub fn close_tool(self: &Rc<Self>, app: &App) -> bool {
        if self.tool_kind().is_none() {
            return false;
        }
        self.drop_tool();
        self.show_content(app);
        self.focus_content();
        true
    }
}
