/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The settings, in the page area of a window.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use linktree::theme::{CUSTOM_THEME, Colors, CustomTheme, DEFAULT_THEME, LEGIBLE, Rgb, THEMES};
use linktree::settings::MOST_TRANSPARENT;
use linktree::{Command, SEARCH_ENGINES, Settings, Shortcut, Shortcuts};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSBox, NSBoxType, NSButton, NSButtonType, NSCellImagePosition,
    NSColor, NSColorPanel, NSColorWell, NSControlStateValueOn, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSImage, NSPopUpButton, NSScrollView, NSSlider,
    NSTextDelegate, NSTextField, NSTextView, NSTextViewDelegate, NSWindow, NSWindowOrderingMode,
};
use objc2_foundation::{
    NSMutableAttributedString, NSNotification, NSObject, NSRange, NSRect, NSSize,
    ns_string,
};

use crate::app::App;
use crate::flow::Flow;
use crate::run_loop::defer;
use crate::theme_preview::{Look, TILE, WindowPreview};
use crate::ui::{self, LayoutView, rect};
use crate::window::tools::{self, Tool, ToolKind};

/// The width of what a tab shows.
pub(crate) const INNER: f64 = 656.0;
pub(crate) const LEFT: f64 = 24.0;
const ROW: f64 = 30.0;
/// Where the surfaces behind groups of settings begin, left of what is on them.
const EDGE: f64 = 8.0;
/// The space between two groups.
const GROUP_GAP: f64 = 14.0;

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

impl SiteList {
    fn of(self, settings: &mut Settings) -> &mut Vec<String> {
        match self {
            SiteList::Links => &mut settings.excluded_sites,
            SiteList::AdBlockerOff => &mut settings.ad_blocker_off_sites,
            SiteList::NeverSavePasswords => &mut settings.never_save_passwords,
        }
    }
}

/// A list of sites that shows.
struct ShownList {
    text: Retained<NSTextView>,
    list: SiteList,
    /// The sites it had when it was filled or saved last.
    before: Vec<String>,
}

impl ShownList {
    fn sites(&self) -> Vec<String> {
        lines(&self.text.string().to_string())
    }
}

/// What somebody did to a list of sites.
struct ListEdit {
    list: SiteList,
    before: Vec<String>,
    after: Vec<String>,
}

fn lines(text: &str) -> Vec<String> {
    let lines = text.lines().map(|line| line.trim().to_owned());
    lines.filter(|line| !line.is_empty()).collect()
}

thread_local! {
    /// The list of sites on the tab that shows, if it has one.
    static SHOWN_LIST: RefCell<Option<ShownList>> = const { RefCell::new(None) };
    /// What the Extensions tab says about the filter lists, to update it when they change.
    static FILTER_STATUS: RefCell<Option<Retained<NSTextField>>> =
        const { RefCell::new(None) };
}

define_class!(
    /// Saves the list of sites that shows once somebody is done with it. Each letter would leave
    /// its trace in the sync.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSSettingsController"]
    struct SettingsController;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for SettingsController {}

    // SAFETY: The method has the right signature.
    unsafe impl NSTextDelegate for SettingsController {
        #[unsafe(method(textDidEndEditing:))]
        fn text_did_end_editing(&self, _: &NSNotification) {
            defer(|app| {
                save_list(app);
                refresh_list(app);
            });
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSTextViewDelegate for SettingsController {}
);

/// What was typed into the list that shows since it was saved last.
fn take_list_edit() -> Option<ListEdit> {
    SHOWN_LIST.with_borrow_mut(|shown| {
        let shown = shown.as_mut()?;
        let after = shown.sites();
        let before = std::mem::replace(&mut shown.before, after.clone());
        (before != after).then_some(ListEdit {
            list: shown.list,
            before,
            after,
        })
    })
}

/// Change what was changed in a list, and leave alone what other Macs or windows did to it.
fn apply_list_edit(app: &App, edit: ListEdit) {
    app.change_settings(|settings| {
        let sites = edit.list.of(settings);
        *sites = linktree::settings::merge_list(sites, &edit.before, edit.after);
    });
}

/// Save what was typed into the list that shows.
pub fn save_list(app: &App) {
    if let Some(edit) = take_list_edit() {
        apply_list_edit(app, edit);
    }
}

/// Show what became of the list of sites, unless somebody is typing there.
pub fn refresh_list(app: &App) {
    SHOWN_LIST.with_borrow_mut(|shown| {
        let Some(shown) = shown else {
            return;
        };
        let text = &shown.text;
        let has_keyboard = text
            .window()
            .and_then(|window| window.firstResponder())
            .is_some_and(|responder| std::ptr::addr_eq(&*responder, &**text));
        let sites = shown.list.of(&mut app.settings()).join("\n");
        let sites_there = lines(&sites);
        if !has_keyboard && shown.sites() == shown.before && shown.before != sites_there {
            text.setString(&ui::string(&sites));
            shown.before = sites_there;
        }
    });
}

/// The name of the tab that is only there if sync is.
pub(crate) const SYNC: &str = "Sync";

type MakePage = fn(&App) -> Page;

/// The tabs of the page, in order.
fn tabs() -> Vec<(&'static str, MakePage)> {
    let mut tabs: Vec<(_, MakePage)> = vec![
        ("General", general),
        ("Appearance", appearance),
        (SYNC, crate::sync_settings::page),
        ("Links", links),
        ("Extensions", extensions),
        ("Passwords", passwords),
        ("Shortcuts", shortcuts),
    ];
    tabs.retain(|(name, _)| *name != SYNC || crate::sync::is_available());
    tabs
}

/// The height of the row of tabs.
const TAB_BAR: f64 = 40.0;
/// The height of tabs that are not longer than the page.
pub(crate) const HEIGHT: f64 = 440.0;

/// What a tab shows, and how tall that is.
pub(crate) struct Page {
    pub view: Retained<LayoutView>,
    pub height: f64,
}

/// The settings, while they are open.
struct Open {
    body: Retained<LayoutView>,
    scroll: Retained<NSScrollView>,
    /// How the tab fits into narrow windows.
    flow: Rc<RefCell<Option<Flow>>>,
    tabs: Vec<(&'static str, Retained<NSButton>)>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
    /// The tab that shows, also the next time the settings open.
    static TAB: Cell<&'static str> = const { Cell::new("General") };
    /// The theme whose colors the Appearance tab shows instead of the themes: [`CUSTOM_THEME`],
    /// which has no name yet, or a saved one.
    static EDITED_THEME: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Show the settings at the Extensions tab.
pub fn show_extensions(app: &App) {
    TAB.set("Extensions");
    show(app);
    rebuild(app, "Extensions");
}

/// Show the settings at the Sync tab.
pub fn show_sync(app: &App) {
    TAB.set(SYNC);
    show(app);
    rebuild(app, SYNC);
    crate::sync_settings::focus(app);
}

/// Whether the settings are open at a tab.
pub(crate) fn is_showing(tab: &str) -> bool {
    TAB.get() == tab && OPEN.with_borrow(|open| open.is_some())
}

/// Make a tab again, if it shows.
pub(crate) fn refresh_tab(app: &App, tab: &'static str) {
    if is_showing(tab) {
        rebuild(app, tab);
    }
}

/// Make room again after words on a tab changed.
pub(crate) fn place_again() {
    let body = OPEN.with_borrow(|open| open.as_ref().map(|open| open.body.clone()));
    if let Some(body) = body {
        body.place_subviews();
    }
}

/// Show what is new about the filter lists, if the settings are open.
pub fn refresh_extensions(_: &App) {
    FILTER_STATUS.with_borrow(|status| {
        if let Some(status) = status {
            status.setStringValue(&ui::string(&crate::ad_blocker::status()));
        }
    });
    place_again();
}

/// Show the settings in the page area of the front window.
pub fn show(app: &App) {
    tools::show(app, ToolKind::Settings, |app, _| {
        let body = create(app);
        Tool {
            body,
            column: Some(INNER - 2.0 * EDGE),
            focus: None,
        }
    });
}

/// The page was closed.
pub fn closed() {
    stop_recording(None);
    EDITED_THEME.set(None);
    OPEN.set(None);
    let edit = take_list_edit();
    SHOWN_LIST.set(None);
    if let Some(edit) = edit {
        defer(|app| apply_list_edit(app, edit));
    }
    crate::sync_settings::closed();
    if let Some(mtm) = MainThreadMarker::new() &&
        NSColorPanel::sharedColorPanelExists(mtm)
    {
        NSColorPanel::sharedColorPanel(mtm).orderOut(None);
    }
}

fn create(app: &App) -> Retained<LayoutView> {
    let mtm = app.mtm;
    let body = LayoutView::new(mtm);
    let tabs: Vec<_> = tabs()
        .into_iter()
        .map(|(title, _)| {
            let button = NSButton::new(mtm);
            button.setBordered(false);
            button.setTitle(&ui::string(title));
            ui::on_action(&button, move |_| {
                defer(move |app| {
                    EDITED_THEME.set(None);
                    rebuild(app, title);
                    if title == SYNC {
                        crate::sync_settings::focus(app);
                    }
                });
            });
            body.addSubview(&button);
            (title, button)
        })
        .collect();
    // What is behind the chosen tab, and slides to the next one.
    let pill = NSBox::new(mtm);
    pill.setBoxType(NSBoxType::Custom);
    pill.setBorderWidth(0.0);
    pill.setCornerRadius(ui::ROW_RADIUS);
    pill.setFillColor(&crate::theme::chosen());
    body.addSubview_positioned_relativeTo(&pill, NSWindowOrderingMode::Below, None);
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    body.addSubview(&scroll);
    let flow = Rc::new(RefCell::new(None));
    {
        let (tabs, scroll, flow) = (tabs.clone(), scroll.clone(), flow.clone());
        let shown = Cell::new("");
        body.set_layout(move |body| {
            let NSSize { width, height } = body.frame().size;
            let column = INNER - 2.0 * EDGE;
            let left = ((width - column) / 2.0).round().max(32.0);
            let (mut x, mut y) = (left, 0.0);
            for (name, tab) in &tabs {
                let size = tab.intrinsicContentSize().width.ceil() + 20.0;
                // The tabs go on below each other when there is no room.
                if x > left && x + size > width - left {
                    (x, y) = (left, y + 30.0);
                }
                let frame = rect(x, y, size, 28.0);
                tab.setFrame(frame);
                if *name == TAB.get() {
                    match shown.replace(name) {
                        before if before.is_empty() || before == *name => pill.setFrame(frame),
                        _ => ui::glide(0.25, || pill.setFrame(frame)),
                    }
                }
                x += size + 2.0;
            }
            let top = TAB_BAR + y;
            scroll.setFrame(rect(0.0, top, width, (height - top).max(0.0)));
            if let Some(flow) = &*flow.borrow() {
                place_page(&scroll, flow);
            }
        });
    }
    OPEN.set(Some(Open {
        body: body.clone(),
        scroll,
        flow,
        tabs,
    }));
    fill_tab(app);
    body
}

/// Put the tab in the middle of the page, and fit it into a narrow one.
fn place_page(scroll: &NSScrollView, flow: &Flow) {
    let Some(document) = scroll.documentView() else {
        return;
    };
    let width = scroll.contentSize().width;
    let left = ((width - INNER) / 2.0).round().max(32.0 - EDGE);
    // In the narrowest windows the surfaces come closer to the right side.
    let column = (width - 2.0 * left).max((width - left).min(200.0)).clamp(160.0, INNER);
    let height = flow.place(column);
    document.setFrameSize(NSSize::new(width, height + 24.0));
    if let Some(page) = document.subviews().firstObject() {
        page.setFrame(rect(left, 0.0, column, height));
    }
}

/// Make what the chosen tab shows.
fn fill_tab(app: &App) {
    let tabs = tabs();
    // Sync may be gone since the last time.
    let (chosen, make) = tabs
        .iter()
        .copied()
        .find(|(name, _)| *name == TAB.get())
        .unwrap_or(tabs[0]);
    TAB.set(chosen);
    SHOWN_LIST.set(None);
    let Page { view, height } = make(app);
    OPEN.with_borrow(|open| {
        let Some(open) = open else {
            return;
        };
        for (name, tab) in &open.tabs {
            let (weight, color) = match *name == chosen {
                true => (0.23, crate::theme::foreground()),
                false => (0.0, crate::theme::secondary()),
            };
            let title = crate::start_view::styled(name, &ui::font(13.0, weight), &color, 0.0);
            let title = NSMutableAttributedString::from_attributed_nsstring(&title);
            let middle = objc2_app_kit::NSMutableParagraphStyle::new();
            middle.setAlignment(objc2_app_kit::NSTextAlignment::Center);
            // SAFETY: The key takes a paragraph style, and the range is the whole title.
            unsafe {
                title.addAttribute_value_range(
                    objc2_app_kit::NSParagraphStyleAttributeName,
                    &middle,
                    NSRange::new(0, title.length()),
                );
            }
            tab.setAttributedTitle(&title);
        }
        let document = LayoutView::new(app.mtm);
        view.setFrame(rect(0.0, 0.0, INNER, height));
        document.setFrame(rect(0.0, 0.0, INNER, height + 24.0));
        document.addSubview(&view);
        open.flow.replace(Some(Flow::new(&view, INNER, height, LEFT)));
        open.scroll.setDocumentView(Some(&document));
        open.body.place_subviews();
    });
}

/// Show a tab, or show it again after something changed all of it.
fn rebuild(app: &App, tab: &'static str) {
    let is_same = TAB.replace(tab) == tab;
    let scroll = OPEN.with_borrow(|open| open.as_ref().map(|open| open.scroll.clone()));
    let Some(scroll) = scroll else {
        return;
    };
    let place = scroll.contentView().bounds().origin;
    save_list(app);
    fill_tab(app);
    if is_same {
        scroll.contentView().scrollToPoint(place);
        scroll.reflectScrolledClipView(&scroll.contentView());
    }
}

/// Put the cursor at the end of the list of sites that shows, for automation.
#[cfg(feature = "automation")]
pub fn edit_list_for_test() -> bool {
    use objc2::Message;
    fn find(view: &objc2_app_kit::NSView) -> Option<Retained<NSTextView>> {
        let found = view.downcast_ref::<NSTextView>().map(|text| text.retain());
        found.or_else(|| view.subviews().iter().find_map(|view| find(&view)))
    }
    let scroll = OPEN.with_borrow(|open| open.as_ref().map(|open| open.scroll.clone()));
    let Some(text) = scroll.and_then(|scroll| find(&scroll)) else {
        return false;
    };
    if let Some(window) = text.window() {
        window.makeFirstResponder(Some(&text));
    }
    text.setSelectedRange(objc2_foundation::NSRange::new(text.string().length(), 0));
    true
}

/// Show a tab, for automation, and with `editor`, the colors of the chosen or a new theme.
#[cfg(feature = "automation")]
pub fn show_tab_for_test(app: &App, tab: usize, editor: bool) {
    let theme = app.settings().theme;
    let is_saved = app.settings().saved_theme(&theme).is_some();
    EDITED_THEME.set(editor.then(|| match is_saved {
        true => theme,
        false => CUSTOM_THEME.to_owned(),
    }));
    let tabs = tabs();
    rebuild(app, tabs[tab.min(tabs.len() - 1)].0);
}

pub(crate) fn text(view: &LayoutView, text: &str, top: f64) {
    let label = ui::label(text, 12.0, view.mtm());
    label.setTextColor(Some(&crate::theme::secondary()));
    label.setFrame(rect(LEFT, top, INNER - 2.0 * LEFT, 16.0));
    view.addSubview(&label);
}

pub(crate) fn name(view: &LayoutView, text: &str, top: f64) {
    let label = ui::label(text, 13.0, view.mtm());
    label.setTextColor(Some(&crate::theme::foreground()));
    label.setFrame(rect(LEFT, top, INNER - 2.0 * LEFT, 18.0));
    view.addSubview(&label);
}

/// A checkbox for a setting. Returns where the next line goes.
fn switch(
    view: &LayoutView,
    title: &str,
    is_on: bool,
    top: f64,
    change: fn(&mut Settings, bool),
) -> f64 {
    let button = ui::text_button(title, view.mtm(), move |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| change(settings, is_on)));
    });
    button.setButtonType(NSButtonType::Switch);
    button.setFont(Some(&ui::font(13.0, 0.0)));
    if is_on {
        button.setState(NSControlStateValueOn);
    }
    button.setFrame(rect(LEFT, top, INNER - 2.0 * LEFT, 20.0));
    view.addSubview(&button);
    top + 30.0
}

/// A quiet surface behind the lines that belong together. Its sides line up with the title and
/// the tabs, and what is on it keeps some distance to them.
pub(crate) fn tray(view: &LayoutView, top: f64, bottom: f64) {
    let tray = NSBox::new(view.mtm());
    tray.setBoxType(NSBoxType::Custom);
    tray.setBorderWidth(1.0);
    tray.setCornerRadius(ui::TRAY_RADIUS);
    tray.setBorderColor(&crate::theme::separator().colorWithAlphaComponent(0.1));
    tray.setFillColor(&crate::theme::tray());
    tray.setFrame(rect(EDGE, top, INNER - 2.0 * EDGE, bottom - top));
    view.addSubview_positioned_relativeTo(&tray, NSWindowOrderingMode::Below, None);
}

/// A thin line between two settings of a group.
fn divider(view: &LayoutView, top: f64) {
    let line = NSBox::new(view.mtm());
    line.setBoxType(NSBoxType::Custom);
    line.setBorderWidth(0.0);
    line.setFillColor(&crate::theme::hover());
    line.setFrame(rect(LEFT, top, INNER - 2.0 * LEFT, 1.0));
    view.addSubview(&line);
}

fn general(app: &App) -> Page {
    let mtm = app.mtm;
    let settings = app.settings();
    let view = LayoutView::new(mtm);
    let mut top = 12.0;
    name(&view, "Search with", top + 4.0);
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
    view.addSubview(&engines);
    top += 36.0;
    divider(&view, top);
    top += 10.0;

    name(&view, "Pages that stay loaded", top + 4.0);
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
    view.addSubview(&awake);
    text(
        &view,
        "Other pages sleep to save memory until you select them.",
        top + 32.0,
    );
    top += 58.0;
    divider(&view, top);
    top += 10.0;

    name(&view, "New windows open", top + 4.0);
    let page = NSTextField::new(mtm);
    page.setStringValue(&ui::string(&settings.new_window_page));
    page.setPlaceholderString(Some(&ui::string("The start page")));
    page.setFont(Some(&ui::font(13.0, 0.0)));
    if let Some(cell) = page.cell() {
        cell.setSendsActionOnEndEditing(true);
    }
    ui::on_action(&page, |sender| {
        let text = sender
            .downcast_ref::<NSTextField>()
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
    view.addSubview(&page);
    text(
        &view,
        "An address, or nothing for the start page with your bookmarks and history.",
        top + 32.0,
    );
    top += 62.0;
    tray(&view, 0.0, top);
    let start = top + GROUP_GAP;
    top = start + 14.0;

    let title_bar = ui::text_button("Show title bar", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.show_title_bar = is_on));
    });
    title_bar.setButtonType(NSButtonType::Switch);
    title_bar.setFont(Some(&ui::font(13.0, 0.0)));
    if settings.show_title_bar {
        title_bar.setState(NSControlStateValueOn);
    }
    title_bar.setFrame(rect(LEFT, top, 200.0, 20.0));
    view.addSubview(&title_bar);
    top += 30.0;

    let bookmarks = ui::text_button("Show Bookmarks in the sidebar", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.show_bookmarks = is_on));
    });
    bookmarks.setButtonType(NSButtonType::Switch);
    bookmarks.setFont(Some(&ui::font(13.0, 0.0)));
    if settings.show_bookmarks {
        bookmarks.setState(NSControlStateValueOn);
    }
    bookmarks.setFrame(rect(LEFT, top, 300.0, 20.0));
    view.addSubview(&bookmarks);
    top += 30.0;

    let visualizer = ui::text_button("Show a visualizer in the player", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.show_visualizer = is_on));
    });
    visualizer.setButtonType(NSButtonType::Switch);
    visualizer.setFont(Some(&ui::font(13.0, 0.0)));
    if settings.show_visualizer {
        visualizer.setState(NSControlStateValueOn);
    }
    visualizer.setFrame(rect(LEFT, top, 320.0, 20.0));
    view.addSubview(&visualizer);
    top += 30.0;
    top = switch(
        &view,
        "Copy text as soon as it is selected",
        settings.copy_selection,
        top,
        |settings, is_on| settings.copy_selection = is_on,
    );
    text(
        &view,
        "On websites and in notes. Never from passwords or boxes that are typed into.",
        top - 6.0,
    );
    top += 24.0;
    tray(&view, start, top);
    let start = top + GROUP_GAP;
    top = start + 14.0;

    name(
        &view,
        &format!("T-Shirt {}", crate::updater::version()),
        top + 4.0,
    );
    let check = ui::text_button("Check for Updates…", mtm, |_| crate::updater::check(true));
    check.setFrame(rect(INNER - LEFT - 186.0, top - 2.0, 186.0, 28.0));
    view.addSubview(&check);
    text(
        &view,
        "T-Shirt also looks for a new version every time it starts.",
        top + 32.0,
    );
    tray(&view, start, top + 62.0);
    Page {
        view,
        height: top + 70.0,
    }
}

fn appearance(app: &App) -> Page {
    match EDITED_THEME.with_borrow(Clone::clone) {
        Some(theme) => theme_editor(app, theme),
        None => theme_list(app),
    }
}

/// How windows look with a theme and the settings.
fn look(colors: Option<Colors>, settings: &Settings) -> Look {
    // The system's own look does not change with the setting, except behind notes.
    let opacity = match colors {
        Some(_) => settings.opacity(),
        None => 1.0,
    };
    Look {
        colors,
        opacity,
        is_page_see_through: settings.see_through_pages,
    }
}

/// The slider of the window's transparency. `follow` hears about it while it is dragged.
fn transparency(
    view: &LayoutView,
    settings: &Settings,
    top: f64,
    follow: impl Fn(u8) + 'static,
) {
    let mtm = view.mtm();
    name(view, "Transparency", top);
    let amount = ui::label(&format!("{}%", settings.transparency), 13.0, mtm);
    amount.setTextColor(Some(&crate::theme::secondary()));
    amount.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    amount.setFrame(rect(INNER - LEFT - 44.0, top, 44.0, 18.0));
    view.addSubview(&amount);
    let slider = NSSlider::new(mtm);
    slider.setMinValue(0.0);
    slider.setMaxValue(f64::from(MOST_TRANSPARENT));
    slider.setDoubleValue(f64::from(settings.transparency));
    slider.setContinuous(true);
    // SAFETY: Every view has this property.
    let _: () = unsafe { msg_send![&*slider, setAccessibilityLabel: ns_string!("Transparency")] };
    ui::on_action(&slider, move |sender| {
        let Some(slider) = sender.downcast_ref::<NSSlider>() else {
            return;
        };
        let percent = slider.doubleValue().round() as u8;
        amount.setStringValue(&ui::string(&format!("{percent}%")));
        follow(percent);
        // The windows follow the slider at once. It is saved when it is let go.
        let is_dragging = NSApplication::sharedApplication(slider.mtm())
            .currentEvent()
            .is_some_and(|event| {
                matches!(
                    event.r#type(),
                    NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged
                )
            });
        defer(move |app| match is_dragging {
            true => {
                let mut settings = app.settings();
                settings.transparency = percent;
                for window in app.windows() {
                    window.set_transparency(&settings);
                }
            },
            false => app.change_settings(|settings| settings.transparency = percent),
        });
    });
    slider.setFrame(rect(INNER - LEFT - 260.0, top - 2.0, 206.0, 22.0));
    view.addSubview(&slider);
}

/// How many themes are next to each other.
const COLUMNS: usize = 5;
const TILE_ROW: f64 = 96.0;

/// The themes to choose from, as small windows, and how see-through the window is.
fn theme_list(app: &App) -> Page {
    let mtm = app.mtm;
    let settings = app.settings();
    let view = LayoutView::new(mtm);
    let custom = settings.custom_theme.colors();
    let chosen = match settings.theme_colors() {
        Some(_) => settings.theme.as_str(),
        None => DEFAULT_THEME,
    };
    // A saved theme that cannot be read is left out.
    let saved = settings
        .saved_themes
        .iter()
        .filter_map(|theme| Some((theme.name.as_str(), Some(theme.colors.colors()?))));
    let themes = std::iter::once((DEFAULT_THEME, None))
        .chain(THEMES.iter().map(|(name, _)| (*name, Colors::named(name))))
        .chain(saved)
        .chain([(CUSTOM_THEME, custom.or_else(|| settings.theme_colors()))]);
    let space = (INNER - 2.0 * LEFT - TILE.width) / (COLUMNS - 1) as f64;
    let mut count = 0;
    for (index, (name, colors)) in themes.enumerate() {
        count = index + 1;
        let is_custom = name == CUSTOM_THEME;
        let button = NSButton::new(mtm);
        button.setBordered(false);
        button.setImage(Some(&crate::theme_preview::tile(
            look(colors, &settings),
            name == chosen,
        )));
        button.setImagePosition(NSCellImagePosition::ImageAbove);
        let title = match (is_custom, custom) {
            (true, None) => "New Theme…",
            (true, Some(_)) => "Custom…",
            (false, _) => name,
        };
        let (weight, color) = match name == chosen {
            true => (0.23, crate::theme::foreground()),
            false => (0.0, crate::theme::secondary()),
        };
        button.setAttributedTitle(&crate::start_view::styled(
            title,
            &ui::font(11.0, weight),
            &color,
            0.0,
        ));
        if let Some(cell) = button.cell() {
            cell.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
        }
        button.setToolTip(Some(&ui::string(title)));
        let name = name.to_owned();
        ui::on_action(&button, move |_| {
            let name = name.clone();
            defer(move |app| {
                app.change_settings(|settings| {
                    if is_custom && settings.custom_theme.colors().is_none() {
                        settings.custom_theme = CustomTheme::new(
                            settings.theme_colors().unwrap_or(FIRST_CUSTOM),
                        );
                    }
                    settings.theme.clone_from(&name);
                });
                EDITED_THEME.set(is_custom.then_some(name));
                rebuild(app, "Appearance");
            });
        });
        let left = LEFT + space * (index % COLUMNS) as f64;
        let top = 14.0 + TILE_ROW * (index / COLUMNS) as f64;
        button.setFrame(rect(left.round(), top, TILE.width, TILE_ROW - 6.0));
        view.addSubview(&button);
    }
    let mut top = 14.0 + TILE_ROW * count.div_ceil(COLUMNS) as f64 + 4.0;
    tray(&view, 0.0, top);
    let start = top + GROUP_GAP;
    top = start + 18.0;
    if settings.saved_theme(chosen).is_some() {
        name(&view, &format!("Your theme “{chosen}”"), top);
        let edit = ui::text_button("Edit…", mtm, |_| {
            defer(|app| {
                EDITED_THEME.set(Some(app.settings().theme));
                rebuild(app, "Appearance");
            });
        });
        edit.setFrame(rect(INNER - LEFT - 190.0, top - 6.0, 90.0, 28.0));
        view.addSubview(&edit);
        let delete = delete_button(chosen.to_owned(), mtm);
        delete.setFrame(rect(INNER - LEFT - 90.0, top - 6.0, 90.0, 28.0));
        view.addSubview(&delete);
        top += 40.0;
    }
    transparency(&view, &settings, top, |_| {});
    text(
        &view,
        "With a theme, the desktop shows through the window. Websites stay solid.",
        top + 24.0,
    );
    top += 56.0;
    top = switch(
        &view,
        "See-through notes, projects and start page",
        settings.see_through_pages,
        top,
        |settings, is_on| settings.see_through_pages = is_on,
    );
    top += 4.0;
    tray(&view, start, top);
    Page {
        view,
        height: top + 10.0,
    }
}

/// The button that forgets a saved theme, once that is confirmed.
fn delete_button(theme: String, mtm: MainThreadMarker) -> Retained<NSButton> {
    ui::text_button("Delete…", mtm, move |sender| {
        let window = sender
            .downcast_ref::<objc2_app_kit::NSView>()
            .and_then(|view| view.window());
        let theme = theme.clone();
        ui::alert(
            window.as_deref(),
            &format!("Delete the theme “{theme}”?"),
            "Its colors are forgotten. Windows go back to the default theme.",
            &["Delete", "Cancel"],
            None,
            mtm,
            move |button| {
                if button == 0 {
                    defer(move |app| {
                        app.change_settings(|settings| settings.delete_theme(&theme));
                        EDITED_THEME.set(None);
                        rebuild(app, "Appearance");
                    });
                }
            },
        );
    })
}

/// Take in a color that was typed but not confirmed, before the editor goes away.
fn finish_typing(field: &NSTextField) {
    if let Some(window) = field.window() {
        window.makeFirstResponder(None);
    }
}

/// Give the saved theme that is edited the name that was typed. Returns whether one is edited.
fn rename_edited(app: &App, typed: &str) -> bool {
    let Some(theme) = EDITED_THEME
        .with_borrow(Clone::clone)
        .filter(|theme| theme != CUSTOM_THEME)
    else {
        return false;
    };
    if typed.trim() != theme {
        let mut name = theme.clone();
        app.change_settings(|settings| name = settings.rename_theme(&theme, typed));
        EDITED_THEME.set(Some(name));
    }
    true
}

/// What a custom theme starts from when no theme is chosen.
const FIRST_CUSTOM: Colors = Colors {
    background: Rgb(0x23, 0x38, 0x4a),
    foreground: Rgb(0xf3, 0xe9, 0xdc),
    accent: Rgb(0xff, 0x9f, 0x6b),
};

/// What the editor says about how well the text can be read.
fn legibility(colors: &Colors) -> String {
    let contrast = colors.foreground.contrast(colors.background);
    match contrast >= LEGIBLE {
        true => format!("Text is easy to read on this background ({contrast:.1}:1)."),
        false => format!(
            "Text is close to the background ({contrast:.1}:1), so T-Shirt adjusts it to stay \
             readable."
        ),
    }
}

/// The name and colors of a saved theme or of the custom one, with a window that follows them.
fn theme_editor(app: &App, theme: String) -> Page {
    let mtm = app.mtm;
    let settings = app.settings();
    let view = LayoutView::new(mtm);
    let is_saved = theme != CUSTOM_THEME;
    let name_field = NSTextField::new(mtm);
    let leave = {
        let name_field = name_field.clone();
        move || {
            finish_typing(&name_field);
            let typed = name_field.stringValue().to_string();
            defer(move |app| {
                rename_edited(app, &typed);
                EDITED_THEME.set(None);
                rebuild(app, "Appearance");
            });
        }
    };
    let back = {
        let leave = leave.clone();
        ui::icon_button("chevron.left", "Back to Themes", mtm, move |_| leave())
    };
    back.setFrame(rect(LEFT - 6.0, 6.0, 24.0, 24.0));
    view.addSubview(&back);
    let title = ui::label(if is_saved { "Edit Theme" } else { "New Theme" }, 15.0, mtm);
    title.setFont(Some(&ui::bold_font(15.0)));
    title.setTextColor(Some(&crate::theme::foreground()));
    title.setFrame(rect(LEFT + 24.0, 8.0, 300.0, 20.0));
    view.addSubview(&title);

    let colors = match settings.saved_theme(&theme) {
        Some(saved) => saved.colors.colors(),
        None => settings.custom_theme.colors(),
    }
    .unwrap_or(FIRST_CUSTOM);
    let width = INNER - 2.0 * LEFT;
    let preview = WindowPreview::new(look(Some(colors), &settings), mtm);
    preview.setFrame(rect(LEFT, 42.0, width, 236.0));
    view.addSubview(&preview);
    let reading = ui::label(&legibility(&colors), 12.0, mtm);
    reading.setTextColor(Some(&crate::theme::secondary()));
    reading.setFrame(rect(LEFT, 288.0, width, 16.0));
    view.addSubview(&reading);

    let wells = [(); 3].map(|()| NSColorWell::new(mtm));
    show_theme_colors(&wells, Some(colors));
    let fields = [(); 3].map(|()| NSTextField::new(mtm));
    // What follows a color that changed.
    let changed: Rc<dyn Fn(Colors)> = {
        let (preview, fields, wells) = (preview.clone(), fields.clone(), wells.clone());
        Rc::new(move |colors: Colors| {
            let all = [colors.background, colors.foreground, colors.accent];
            for (field, color) in fields.iter().zip(all) {
                field.setStringValue(&ui::string(&color.hex()));
            }
            show_theme_colors(&wells, Some(colors));
            preview.change(|look| look.colors = Some(colors));
            reading.setStringValue(&ui::string(&legibility(&colors)));
            defer(move |app| {
                // The theme can have been saved or renamed since the editor opened. A color that
                // arrives after the editor closed changes nothing.
                let Some(theme) = EDITED_THEME.with_borrow(Clone::clone) else {
                    return;
                };
                app.change_settings(|settings| {
                    let saved = settings
                        .saved_themes
                        .iter_mut()
                        .find(|saved| saved.name == theme);
                    match saved {
                        Some(saved) => saved.colors = CustomTheme::new(colors),
                        None => settings.custom_theme = CustomTheme::new(colors),
                    }
                    settings.theme = theme;
                });
            });
        })
    };
    let mut top = 328.0;
    name(&view, "Name", top + 4.0);
    name_field.setFont(Some(&ui::font(12.0, 0.0)));
    name_field.setPlaceholderString(Some(ns_string!("My Theme")));
    name_field.setUsesSingleLineMode(true);
    if is_saved {
        name_field.setStringValue(&ui::string(&theme));
    }
    if let Some(cell) = name_field.cell() {
        cell.setScrollable(true);
        cell.setSendsActionOnEndEditing(is_saved);
    }
    // SAFETY: Every view has this property.
    let _: () = unsafe {
        msg_send![&*name_field, setAccessibilityLabel: ns_string!("Name of the theme")]
    };
    ui::on_action(&name_field, |sender| {
        let typed = sender
            .downcast_ref::<NSTextField>()
            .map(|field| field.stringValue().to_string());
        if let Some(typed) = typed {
            defer(move |app| {
                rename_edited(app, &typed);
            });
        }
    });
    name_field.setFrame(rect(INNER - LEFT - 260.0, top + 1.0, 260.0, 24.0));
    view.addSubview(&name_field);
    top += 38.0;
    let parts = ["Background", "Text", "Accent"];
    let hexes = [colors.background, colors.foreground, colors.accent].map(Rgb::hex);
    for (index, title) in parts.into_iter().enumerate() {
        name(&view, title, top + 4.0);
        let (well, field) = (&wells[index], &fields[index]);
        field.setStringValue(&ui::string(&hexes[index]));
        field.setFont(Some(&ui::font(12.0, 0.0)));
        // SAFETY: Every view has this property.
        let _: () = unsafe {
            msg_send![&**field, setAccessibilityLabel: &*ui::string(&format!("{title}, in hex"))]
        };
        if let Some(cell) = field.cell() {
            cell.setSendsActionOnEndEditing(true);
        }
        well.setFrame(rect(INNER - LEFT - 150.0, top, 50.0, 26.0));
        field.setFrame(rect(INNER - LEFT - 90.0, top + 1.0, 90.0, 24.0));
        view.addSubview(well);
        view.addSubview(field);
        {
            let (wells, changed) = (wells.clone(), changed.clone());
            ui::on_action(well, move |_| {
                if let Some(colors) = well_colors(&wells) {
                    changed(colors);
                }
            });
        }
        let (wells, changed) = (wells.clone(), changed.clone());
        ui::on_action(field, move |sender| {
            let typed = sender
                .downcast_ref::<NSTextField>()
                .and_then(|field| Rgb::parse(&field.stringValue().to_string()));
            let Some(mut colors) = well_colors(&wells) else {
                return;
            };
            let part = match index {
                0 => &mut colors.background,
                1 => &mut colors.foreground,
                _ => &mut colors.accent,
            };
            // What is not a color gives way to the one from before.
            let before = *part;
            *part = typed.unwrap_or(before);
            changed(colors);
        });
        top += 38.0;
    }
    top += 10.0;
    transparency(&view, &settings, top, move |percent| {
        let opacity = 1.0 - f64::from(percent) / 100.0;
        preview.change(|look| look.opacity = opacity);
    });
    top += 36.0;
    tray(&view, 316.0, top);
    top += GROUP_GAP;
    let done = match is_saved {
        true => {
            let delete = delete_button(theme, mtm);
            delete.setFrame(rect(LEFT, top, 90.0, 30.0));
            view.addSubview(&delete);
            ui::text_button("Done", mtm, move |_| leave())
        },
        false => {
            text(&view, "Saved themes are kept with the others.", top + 7.0);
            ui::text_button("Save Theme", mtm, move |_| {
                finish_typing(&name_field);
                let typed = name_field.stringValue().to_string();
                let Some(colors) = well_colors(&wells) else {
                    return;
                };
                defer(move |app| {
                    let id = app.library.borrow().new_id().unwrap_or_default();
                    app.change_settings(|settings| {
                        settings.save_theme(&typed, colors, id);
                    });
                    EDITED_THEME.set(None);
                    rebuild(app, "Appearance");
                });
            })
        },
    };
    done.setFrame(rect(INNER - LEFT - 120.0, top, 120.0, 30.0));
    view.addSubview(&done);
    Page {
        view,
        height: top + 40.0,
    }
}

/// A box with a list of sites, down to the end of the page, on a surface that begins above it.
fn site_list(app: &App, view: &LayoutView, list: SiteList, tray_top: f64, top: f64) {
    let mtm = app.mtm;
    let scroll = NSTextView::scrollableTextView(mtm);
    let text = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("This is what the method is for");
    text.setRichText(false);
    text.setAutomaticTextReplacementEnabled(false);
    text.setFont(Some(&crate::ui::font(12.0, 0.0)));
    let sites = list.of(&mut app.settings()).join("\n");
    text.setString(&ui::string(&sites));
    let controller = SettingsController::alloc(mtm).set_ivars(());
    // SAFETY: This is the right signature for `init`.
    let controller: Retained<SettingsController> = unsafe { msg_send![super(controller), init] };
    text.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    // The text view does not keep its delegate.
    ui::attach(&text, &controller);
    // Its edges show where to type.
    text.setDrawsBackground(false);
    text.setTextColor(Some(&crate::theme::foreground()));
    text.setTextContainerInset(NSSize::new(4.0, 6.0));
    scroll.setDrawsBackground(false);
    let frame = rect(LEFT, top, INNER - 2.0 * LEFT, HEIGHT - top - 40.0);
    let outline = NSBox::new(mtm);
    outline.setBoxType(NSBoxType::Custom);
    outline.setBorderWidth(1.0);
    outline.setCornerRadius(ui::ROW_RADIUS);
    outline.setBorderColor(&crate::theme::separator());
    outline.setFillColor(&crate::theme::background().colorWithAlphaComponent(0.5));
    outline.setFrame(frame);
    view.addSubview(&outline);
    scroll.setFrame(objc2_foundation::NSInsetRect(frame, 1.0, 1.0));
    view.addSubview(&scroll);
    tray(view, tray_top, HEIGHT - 24.0);
    SHOWN_LIST.set(Some(ShownList {
        text,
        list,
        before: lines(&sites),
    }));
}

fn links(app: &App) -> Page {
    let mtm = app.mtm;
    let view = LayoutView::new(mtm);
    name(&view, "Sites that open links in the same Tee", 20.0);
    text(
        &view,
        "One per line. Use *.example.com to include everything under a site.",
        42.0,
    );
    site_list(app, &view, SiteList::Links, 0.0, 66.0);
    Page {
        view,
        height: HEIGHT,
    }
}

fn extensions(app: &App) -> Page {
    let mtm = app.mtm;
    let settings = app.settings();
    let view = LayoutView::new(mtm);
    let heading = ui::label("Ad Blocker", 13.0, mtm);
    heading.setFont(Some(&crate::ui::bold_font(13.0)));
    heading.setFrame(rect(LEFT, 20.0, INNER - 2.0 * LEFT, 18.0));
    view.addSubview(&heading);
    text(
        &view,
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
    switch.setFont(Some(&ui::font(13.0, 0.0)));
    if settings.ad_blocker {
        switch.setState(NSControlStateValueOn);
    }
    switch.setFrame(rect(LEFT, 70.0, 260.0, 20.0));
    view.addSubview(&switch);
    let status = ui::label(&crate::ad_blocker::status(), 12.0, mtm);
    status.setTextColor(Some(&crate::theme::secondary()));
    status.setFrame(rect(LEFT, 104.0, INNER - 2.0 * LEFT - 150.0, 16.0));
    view.addSubview(&status);
    FILTER_STATUS.with_borrow_mut(|cell| *cell = Some(status));
    let update = ui::text_button("Update Lists", mtm, |_| {
        defer(crate::ad_blocker::update_lists);
    });
    update.setFrame(rect(INNER - LEFT - 132.0, 98.0, 132.0, 28.0));
    view.addSubview(&update);
    tray(&view, 0.0, 142.0);
    name(&view, "Sites where the ad blocker is off", 170.0);
    text(
        &view,
        "One per line. The shield in the sidebar adds and removes them.",
        192.0,
    );
    site_list(app, &view, SiteList::AdBlockerOff, 156.0, 216.0);
    Page {
        view,
        height: HEIGHT,
    }
}

fn passwords(app: &App) -> Page {
    let mtm = app.mtm;
    let settings = app.settings();
    let view = LayoutView::new(mtm);
    let offer = ui::text_button("Offer to save passwords, and fill them in", mtm, |sender| {
        let is_on = sender
            .downcast_ref::<NSButton>()
            .is_some_and(|button| button.state() == NSControlStateValueOn);
        defer(move |app| app.change_settings(|settings| settings.save_passwords = is_on));
    });
    offer.setButtonType(NSButtonType::Switch);
    offer.setFont(Some(&ui::font(13.0, 0.0)));
    if settings.save_passwords {
        offer.setState(NSControlStateValueOn);
    }
    offer.setFrame(rect(LEFT, 20.0, INNER - 2.0 * LEFT, 20.0));
    view.addSubview(&offer);
    text(
        &view,
        "They are kept in your keychain, on secure sites only.",
        44.0,
    );
    tray(&view, 0.0, 74.0);
    name(&view, "Saved passwords", 106.0);
    let import = ui::text_button("Import from Passwords…", mtm, |sender| {
        let window = sender
            .downcast_ref::<objc2_app_kit::NSView>()
            .and_then(|view| view.window());
        if let Some(window) = window {
            import_passwords(&window);
        }
    });
    import.setFrame(rect(INNER - LEFT - 200.0, 100.0, 200.0, 28.0));
    view.addSubview(&import);
    let count = crate::passwords::saved(app).len();
    text(
        &view,
        &match count {
            0 => "None yet.".to_owned(),
            1 => "1 saved password, locked with Touch ID or your Mac's password.".to_owned(),
            count => {
                format!("{count} saved passwords, locked with Touch ID or your Mac's password.")
            },
        },
        130.0,
    );
    let manage = ui::text_button("Show Passwords…", mtm, |_| {
        defer(crate::password_manager::show);
    });
    manage.setFrame(rect(LEFT, 154.0, 180.0, 28.0));
    view.addSubview(&manage);
    tray(&view, 88.0, 196.0);
    name(&view, "Sites whose passwords are never saved", 226.0);
    site_list(app, &view, SiteList::NeverSavePasswords, 210.0, 252.0);
    Page {
        view,
        height: HEIGHT,
    }
}

fn shortcuts(app: &App) -> Page {
    let mtm = app.mtm;
    let settings = app.settings();
    let view = LayoutView::new(mtm);
    text(
        &view,
        "Click a shortcut, then press the new keys. Delete removes it.",
        20.0,
    );
    let reset = ui::text_button("Use Defaults", mtm, |_| {
        defer(|app| {
            app.change_settings(|settings| settings.shortcuts.clear());
            rebuild(app, "Shortcuts");
        });
    });
    reset.setFrame(rect(INNER - LEFT - 124.0, HEIGHT - 52.0, 124.0, 28.0));
    view.addSubview(&reset);

    let list = LayoutView::new(mtm);
    let shortcuts = Shortcuts(&settings);
    let commands = Command::ALL
        .iter()
        .copied()
        .filter(|command| command.is_rebindable());
    let mut row = 4.0;
    for command in commands {
        let label = ui::label(command.title(), 13.0, mtm);
        label.setFrame(rect(0.0, row + 6.0, 300.0, 18.0));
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
    scroll.setDrawsBackground(false);
    scroll.setDocumentView(Some(&list));
    scroll.setFrame(rect(LEFT, 44.0, INNER - 2.0 * LEFT, HEIGHT - 44.0 - 64.0));
    view.addSubview(&scroll);
    tray(&view, 0.0, HEIGHT - 10.0);
    Page {
        view,
        height: HEIGHT,
    }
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
                    rebuild(app, "Shortcuts");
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
