/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Native versions of what pages ask for: menus, dialogs, files, colors and passwords.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use block2::RcBlock;
use linktree::may_navigate;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSColor, NSColorSpace, NSColorWell, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel,
    NSSecureTextField, NSTextField, NSView,
};
use objc2_foundation::{NSArray, NSPoint};
use objc2_uniform_type_identifiers::UTType;
use servo::{
    AuthenticationRequest, ColorPicker, ContextMenu, ContextMenuAction, ContextMenuItem,
    EmbedderControl, EmbedderControlId, FilePicker, PermissionFeature, PermissionRequest, RgbColor,
    SelectElement, SelectElementOptionOrOptgroup, SimpleDialog, WebView,
};
use url::Url;

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

thread_local! {
    /// The text field that has the focus, and the menu that is open.
    static INPUT: Cell<Option<EmbedderControlId>> = const { Cell::new(None) };
    static MENU: RefCell<Option<(EmbedderControlId, Retained<NSMenu>)>> =
        const { RefCell::new(None) };
}

pub fn show(app: &App, window: &Rc<BrowserWindow>, webview: &WebView, control: EmbedderControl) {
    let is_current = window
        .current_page()
        .is_some_and(|page| page.webview.id() == webview.id());
    match control {
        EmbedderControl::InputMethod(input) => {
            if is_current {
                INPUT.set(Some(input.id()));
                let field = window.page_view.view_rect(input.position());
                window.page_view.set_editable(Some(field));
            }
        },
        EmbedderControl::ContextMenu(menu) => show_context_menu(app, window, webview, menu),
        EmbedderControl::SelectElement(select) => show_select(app, window, select),
        EmbedderControl::FilePicker(picker) => pick_files(app, window, picker),
        EmbedderControl::ColorPicker(picker) => pick_color(app, window, picker),
        EmbedderControl::SimpleDialog(dialog) => show_dialog(app, window, webview, dialog),
        EmbedderControl::Tooltip(_) => {},
    }
}

pub fn hide(window: &Rc<BrowserWindow>, id: EmbedderControlId) {
    if INPUT.get() == Some(id) {
        INPUT.set(None);
        window.page_view.set_editable(None);
    }
    let menu = MENU.with_borrow(|menu| menu.clone());
    if let Some((_, menu)) = menu.filter(|(other, _)| *other == id) {
        menu.cancelTracking();
    }
}

/// How long to wait for the choice from a menu that has closed, in seconds. The system does not
/// always report it before the menu is gone.
const CHOICE_DELAY: f64 = 0.3;

/// Something that a page waits for. It can be answered once.
type Pending<T> = Rc<Cell<Option<T>>>;

/// Show a menu over the page. If nothing has answered the page when that is over, then nothing
/// was chosen.
fn run_menu<T: 'static>(
    window: &BrowserWindow,
    id: EmbedderControlId,
    menu: &NSMenu,
    at: NSPoint,
    pending: Pending<T>,
    dismiss: fn(T),
) {
    MENU.set(Some((id, objc2::Message::retain(menu))));
    #[cfg(feature = "automation")]
    crate::automation::choose_from(menu);
    #[cfg(not(feature = "automation"))]
    menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(&window.page_view));
    MENU.set(None);
    #[cfg(feature = "automation")]
    let _ = (window, at);
    ui::after(CHOICE_DELAY, move || {
        if let Some(request) = pending.take() {
            dismiss(request);
            crate::run_loop::wake();
        }
    });
}

fn show_context_menu(
    app: &App,
    window: &Rc<BrowserWindow>,
    webview: &WebView,
    request: ContextMenu,
) {
    let mtm = app.mtm;
    let menu = ui::menu(mtm);
    let (id, position) = (request.id(), request.position());
    let info = request.element_info().clone();
    let items = request.items().to_vec();
    let pending: Pending<ContextMenu> = Rc::new(Cell::new(Some(request)));

    let current = webview.url().map(String::from).unwrap_or_default();
    let add_link = |title: &str, url: &Url, in_background: bool| {
        if !may_navigate(&current, url) {
            return;
        }
        let (weak, url) = (Rc::downgrade(window), url.clone());
        menu.addItem(&ui::menu_item(title, true, mtm, move |_| {
            let (weak, url) = (weak.clone(), url.clone());
            defer(move |app| {
                if let Some(window) = weak.upgrade() {
                    window.open_beneath(app, url, in_background);
                }
            });
        }));
    };
    if let Some(url) = &info.link_url {
        add_link("Open Link in Background", url, true);
    }
    for item in items {
        let ContextMenuItem::Item {
            label,
            action,
            enabled,
        } = item
        else {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        };
        match (action, &info.link_url, &info.image_url) {
            (ContextMenuAction::OpenLinkInNewWebView, Some(url), _) => {
                add_link("Open Link in New Tee", url, false);
            },
            (ContextMenuAction::OpenImageInNewView, _, Some(url)) => {
                add_link("Open Image in New Tee", url, false);
            },
            _ => {
                let pending = pending.clone();
                menu.addItem(&ui::menu_item(&label, enabled, mtm, move |_| {
                    if let Some(request) = pending.take() {
                        request.select(action);
                        crate::run_loop::wake();
                    }
                }));
            },
        }
    }
    let at = window.page_view.view_rect(position).origin;
    run_menu(window, id, &menu, at, pending, ContextMenu::dismiss);
}

fn show_select(app: &App, window: &Rc<BrowserWindow>, select: SelectElement) {
    let mtm = app.mtm;
    let menu = ui::menu(mtm);
    let (id, position) = (select.id(), select.position());
    let selected = select.selected_options();
    let options = select.options().to_vec();
    let pending: Pending<SelectElement> = Rc::new(Cell::new(Some(select)));
    let add = |option: &servo::SelectElementOption, indent: isize| {
        let (pending, id) = (pending.clone(), option.id);
        let item = ui::menu_item(&option.label, !option.is_disabled, mtm, move |_| {
            if let Some(mut select) = pending.take() {
                let mut result = vec![id];
                if select.allow_select_multiple() {
                    // Choosing an option again removes it.
                    result = select.selected_options();
                    match result.iter().position(|other| *other == id) {
                        Some(index) => {
                            result.remove(index);
                        },
                        None => result.push(id),
                    }
                }
                select.select(result);
                select.submit();
                crate::run_loop::wake();
            }
        });
        item.setIndentationLevel(indent);
        if selected.contains(&option.id) {
            item.setState(objc2_app_kit::NSControlStateValueOn);
        }
        menu.addItem(&item);
    };
    for option in &options {
        match option {
            SelectElementOptionOrOptgroup::Option(option) => add(option, 0),
            SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                menu.addItem(&ui::menu_item(label, false, mtm, |_| {}));
                for option in options {
                    add(option, 1);
                }
            },
        }
    }
    let field = window.page_view.view_rect(position);
    menu.setMinimumWidth(field.size.width);
    let below = NSPoint::new(field.origin.x, field.origin.y + field.size.height + 4.0);
    run_menu(window, id, &menu, below, pending, SelectElement::submit);
}

fn pick_files(app: &App, window: &Rc<BrowserWindow>, picker: FilePicker) {
    let panel = NSOpenPanel::openPanel(app.mtm);
    panel.setCanChooseFiles(!picker.select_directory());
    panel.setCanChooseDirectories(picker.select_directory());
    panel.setAllowsMultipleSelection(picker.allow_select_multiple());
    let types: Vec<_> = picker
        .filter_patterns()
        .iter()
        .filter_map(|pattern| UTType::typeWithFilenameExtension(&ui::string(&pattern.0)))
        .collect();
    if !types.is_empty() {
        panel.setAllowedContentTypes(&NSArray::from_retained_slice(&types));
    }
    let picker = Cell::new(Some(picker));
    let panel_ = panel.clone();
    let done = RcBlock::new(move |response: isize| {
        let Some(mut picker) = picker.take() else {
            return;
        };
        if response != NSModalResponseOK {
            return picker.dismiss();
        }
        let paths: Vec<_> = panel_
            .URLs()
            .iter()
            .filter_map(|url| Some(PathBuf::from(url.path()?.to_string())))
            .collect();
        picker.select(&paths);
        picker.submit();
    });
    panel.beginSheetModalForWindow_completionHandler(&window.ns, &done);
}

fn pick_color(app: &App, window: &Rc<BrowserWindow>, mut picker: ColorPicker) {
    let well = NSColorWell::new(app.mtm);
    well.setFrame(rect(0.0, 0.0, 120.0, 32.0));
    if let Some(color) = picker.current_color() {
        let part = |value: u8| f64::from(value) / 255.0;
        well.setColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
            part(color.red),
            part(color.green),
            part(color.blue),
            1.0,
        ));
    }
    let well_ = well.clone();
    ui::alert(
        Some(&window.ns),
        "Pick a color",
        "",
        &["OK", "Cancel"],
        Some(&well),
        app.mtm,
        move |button| {
            let color = well_
                .color()
                .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace());
            if let Some(color) = color.filter(|_| button == 0) {
                let part = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
                picker.select(Some(RgbColor {
                    red: part(color.redComponent()),
                    green: part(color.greenComponent()),
                    blue: part(color.blueComponent()),
                }));
            }
            picker.submit();
        },
    );
}

fn show_dialog(app: &App, window: &Rc<BrowserWindow>, webview: &WebView, dialog: SimpleDialog) {
    // Say who is talking, so that nobody takes this for a message from the app.
    let title = format!("{} says", site_name(webview.url()));
    let message: String = dialog.message().chars().take(2000).collect();
    let (buttons, field): (&[_], _) = match &dialog {
        SimpleDialog::Alert(_) => (&["OK"], None),
        SimpleDialog::Confirm(_) => (&["OK", "Cancel"], None),
        SimpleDialog::Prompt(prompt) => {
            let field = text_field(false, app.mtm);
            field.setStringValue(&ui::string(prompt.current_value()));
            (&["OK", "Cancel"], Some(field))
        },
    };
    let accessory = field.clone();
    ui::alert(
        Some(&window.ns),
        &title,
        &message,
        buttons,
        accessory.as_deref().map(|field| field as &NSView),
        app.mtm,
        move |button| {
            if button != 0 {
                return dialog.dismiss();
            }
            match (dialog, field) {
                (SimpleDialog::Prompt(mut prompt), Some(field)) => {
                    prompt.set_current_value(&field.stringValue().to_string());
                    prompt.confirm();
                },
                (dialog, _) => dialog.confirm(),
            }
        },
    );
}

fn text_field(is_secret: bool, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let field = match is_secret {
        true => Retained::into_super(NSSecureTextField::new(mtm)),
        false => NSTextField::new(mtm),
    };
    field.setFrame(rect(0.0, 0.0, 240.0, 24.0));
    field
}

fn site_name(url: Option<Url>) -> String {
    url.as_ref()
        .and_then(|url| url.host_str())
        .unwrap_or("This page")
        .to_owned()
}

pub fn ask_password(app: &App, window: &Rc<BrowserWindow>, request: AuthenticationRequest) {
    let mtm = app.mtm;
    let name = text_field(false, mtm);
    name.setPlaceholderString(Some(&ui::string("Name")));
    let password = text_field(true, mtm);
    password.setPlaceholderString(Some(&ui::string("Password")));
    let fields = LayoutView::new(mtm);
    fields.setFrame(rect(0.0, 0.0, 240.0, 56.0));
    password.setFrame(rect(0.0, 32.0, 240.0, 24.0));
    fields.addSubview(&name);
    fields.addSubview(&password);
    let who = match request.for_proxy() {
        true => "The proxy".to_owned(),
        false => site_name(Some(request.url().clone())),
    };
    let warning = match request.url().scheme() {
        "https" => "",
        _ => "Your password will be sent without encryption.",
    };
    ui::alert(
        Some(&window.ns),
        &format!("{who} asks for a name and password"),
        warning,
        &["Sign In", "Cancel"],
        Some(&fields),
        mtm,
        move |button| {
            if button == 0 {
                request.authenticate(
                    name.stringValue().to_string(),
                    password.stringValue().to_string(),
                );
            }
        },
    );
}

pub fn ask_permission(
    app: &App,
    window: &Rc<BrowserWindow>,
    url: Option<Url>,
    request: PermissionRequest,
) {
    let wish = match request.feature() {
        PermissionFeature::Geolocation => "know your location",
        PermissionFeature::Notifications => "send you notifications",
        PermissionFeature::Camera => "use your camera",
        PermissionFeature::Microphone => "use your microphone",
        PermissionFeature::PersistentStorage => "keep data on your Mac",
        PermissionFeature::ScreenWakeLock(_) => "keep your screen on",
        // Nothing useful comes of the others yet.
        _ => return request.deny(),
    };
    ui::alert(
        Some(&window.ns),
        &format!("{} wants to {wish}", site_name(url)),
        "",
        &["Don’t Allow", "Allow"],
        None,
        app.mtm,
        move |button| match button {
            1 => request.allow(),
            _ => request.deny(),
        },
    );
}

/// Links such as `mailto:` belong to other apps. Only open them if the user agrees, as pages can
/// follow links on their own.
pub fn offer_external(app: &App, window: &Rc<BrowserWindow>, url: String) {
    let shown: String = url.chars().take(200).collect();
    ui::alert(
        Some(&window.ns),
        "Open this link in another app?",
        &shown,
        &["Open", "Cancel"],
        None,
        app.mtm,
        move |button| {
            if button == 0 {
                ui::open_externally(&url);
            }
        },
    );
}
