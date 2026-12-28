/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Small helpers for building views.

use std::cell::{Cell, RefCell};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSButton, NSControl, NSFont, NSImage,
    NSImageSymbolConfiguration, NSLineBreakMode, NSMenu, NSMenuItem, NSPasteboard,
    NSPasteboardTypeString, NSTextField, NSView, NSWindow,
};
use objc2_foundation::{
    NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSTimer, NSURL, ns_string,
};

/// How round things are. What is inside something round is less so, by the space between them,
/// so that both corners have the same center: a row on a tray, a picture on a card.
pub const TRAY_RADIUS: f64 = 14.0;
pub const ROW_RADIUS: f64 = 7.0;

pub fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(width.max(0.0), height.max(0.0)),
    )
}

pub fn string(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

/// One of Apple's icons.
pub fn symbol(name: &str, size: f64) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&string(name), None)?;
    let configuration = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, 0.2);
    image.imageWithSymbolConfiguration(&configuration)
}

/// The family of the app's own text. Releases carry it inside the app, which their build copies
/// from the Mac that builds them: its license allows that, but not keeping it in these sources.
const FONT_FAMILY: &str = "ABCArealMono";

/// The app's font at a size and an `NSFontWeight`: ABC Areal Mono when the app has it or it is
/// installed, else the system font.
pub fn font(size: f64, weight: f64) -> Retained<NSFont> {
    font_from(FONT_FAMILY, size, weight)
}

/// The font of the start page: ABC Areal Semi Mono, else the system font.
pub fn display_font(size: f64, weight: f64) -> Retained<NSFont> {
    font_from("ABCArealSemiMono", size, weight)
}

/// The app's bold font.
pub fn bold_font(size: f64) -> Retained<NSFont> {
    font(size, 0.4)
}

fn font_from(family: &str, size: f64, weight: f64) -> Retained<NSFont> {
    let style = if weight >= 0.35 {
        "Bold"
    } else if weight >= 0.15 {
        "Medium"
    } else {
        "Regular"
    };
    NSFont::fontWithName_size(&string(&format!("{family}-{style}")), size)
        .unwrap_or_else(|| NSFont::systemFontOfSize_weight(size, weight))
}

pub fn label(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&string(text), mtm);
    label.setFont(Some(&font(size, 0.0)));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label
}

type Action = Box<dyn Fn(&AnyObject)>;

define_class!(
    /// The target of a control or menu item, which calls a closure.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSActionTarget"]
    #[ivars = Action]
    pub struct ActionTarget;

    impl ActionTarget {
        #[unsafe(method(invoke:))]
        fn invoke(&self, sender: &AnyObject) {
            (self.ivars())(sender);
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for ActionTarget {}
);

impl ActionTarget {
    fn new(action: impl Fn(&AnyObject) + 'static, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Box::new(action));
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }
}

type HoverAction = Box<dyn Fn(bool)>;

define_class!(
    /// Hears the pointer come onto a view and leave it, and calls a closure.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSHoverWatcher"]
    #[ivars = HoverAction]
    pub struct HoverWatcher;

    impl HoverWatcher {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &objc2_app_kit::NSEvent) {
            (self.ivars())(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &objc2_app_kit::NSEvent) {
            (self.ivars())(false);
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for HoverWatcher {}
);

/// Call `action` with `true` when the pointer comes onto `view`, and `false` when it leaves.
pub fn on_hover(view: &NSView, action: impl Fn(bool) + 'static) {
    use objc2::AnyThread;
    use objc2_app_kit::{NSTrackingArea, NSTrackingAreaOptions};
    let watcher = HoverWatcher::alloc(view.mtm()).set_ivars(Box::new(action) as HoverAction);
    // SAFETY: This is the right signature for `init`.
    let watcher: Retained<HoverWatcher> = unsafe { msg_send![super(watcher), init] };
    let options = NSTrackingAreaOptions::MouseEnteredAndExited |
        NSTrackingAreaOptions::ActiveAlways |
        NSTrackingAreaOptions::InVisibleRect;
    // SAFETY: The watcher is kept alive for as long as the view, below, and so outlives the area.
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            objc2_foundation::NSRect::ZERO,
            options,
            Some(&watcher),
            None,
        )
    };
    view.addTrackingArea(&area);
    static KEY: u8 = 0;
    // SAFETY: The key is unique, and the association keeps the watcher alive for as long as the
    // view.
    unsafe {
        objc2::ffi::objc_setAssociatedObject(
            (view as *const NSView).cast_mut().cast(),
            (&raw const KEY).cast(),
            Retained::as_ptr(&watcher).cast_mut().cast(),
            objc2::ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
        );
    }
}

/// Call a closure when a control is used. Controls do not keep their target alive, so the target
/// is attached to the control.
pub fn on_action(control: &NSControl, action: impl Fn(&AnyObject) + 'static) {
    let target = ActionTarget::new(action, control.mtm());
    static KEY: u8 = 0;
    // SAFETY: The target understands the action. The key is unique, and the association keeps the
    // target alive for as long as the control.
    unsafe {
        control.setTarget(Some(&target));
        control.setAction(Some(sel!(invoke:)));
        let policy = objc2::ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC;
        objc2::ffi::objc_setAssociatedObject(
            (control as *const NSControl).cast_mut().cast(),
            (&raw const KEY).cast(),
            Retained::as_ptr(&target).cast_mut().cast(),
            policy,
        );
    }
}

/// Keep `object` for as long as `owner`, for delegates, which their views do not keep.
pub fn attach(owner: &NSView, object: &AnyObject) {
    static KEY: u8 = 0;
    // SAFETY: The key is unique to this function, and the association retains the object.
    unsafe {
        objc2::ffi::objc_setAssociatedObject(
            (owner as *const NSView).cast_mut().cast(),
            (&raw const KEY).cast(),
            (object as *const AnyObject).cast_mut().cast(),
            objc2::ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
        );
    }
}

/// A button without a border that shows one of Apple's icons.
pub fn icon_button(
    name: &str,
    help: &str,
    mtm: MainThreadMarker,
    action: impl Fn(&AnyObject) + 'static,
) -> Retained<NSButton> {
    let button = NSButton::new(mtm);
    button.setBordered(false);
    button.setTitle(ns_string!(""));
    set_symbol(&button, name, help);
    on_action(&button, action);
    button
}

pub fn set_symbol(button: &NSButton, name: &str, help: &str) {
    button.setImage(symbol(name, 13.0).as_deref());
    button.setContentTintColor(Some(&crate::theme::secondary()));
    button.setToolTip(Some(&string(help)));
    // SAFETY: Every view has this property.
    let _: () = unsafe { msg_send![button, setAccessibilityLabel: &*string(help)] };
}

pub fn text_button(
    title: &str,
    mtm: MainThreadMarker,
    action: impl Fn(&AnyObject) + 'static,
) -> Retained<NSButton> {
    // SAFETY: There is no target yet.
    let button =
        unsafe { NSButton::buttonWithTitle_target_action(&string(title), None, None, mtm) };
    button.setFont(Some(&font(12.0, 0.0)));
    on_action(&button, action);
    button
}

pub fn menu_item(
    title: &str,
    is_enabled: bool,
    mtm: MainThreadMarker,
    action: impl Fn(&AnyObject) + 'static,
) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&string(title));
    if is_enabled {
        let target = ActionTarget::new(action, mtm);
        // SAFETY: The target understands the action, and is kept alive by the item.
        unsafe {
            item.setTarget(Some(&target));
            item.setAction(Some(sel!(invoke:)));
            item.setRepresentedObject(Some(&target));
        }
    }
    item
}

pub fn menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(true);
    menu
}

/// Copy a password: marked so that clipboard managers leave it out, and taken off the clipboard
/// after a minute, unless something else was copied since.
pub fn copy_secret(text: &str) {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: The constant is always there.
    pasteboard.setString_forType(&string(text), unsafe { NSPasteboardTypeString });
    // The type that clipboard managers agree on for what they should not keep.
    pasteboard.setString_forType(&string(""), &string("org.nspasteboard.ConcealedType"));
    let copied = pasteboard.changeCount();
    after(60.0, move || {
        let pasteboard = NSPasteboard::generalPasteboard();
        if pasteboard.changeCount() == copied {
            pasteboard.clearContents();
        }
    });
}

/// Paste the copied text without its look. Plain text drops fonts and colours, but not letters
/// that only look bold or italic, such as 𝙝𝙚𝙡𝙡𝙤, so those are turned into ordinary ones.
pub fn paste_and_match_style(window: &NSWindow) {
    let mtm = window.mtm();
    let paste_plain_text = || {
        // SAFETY: The action takes a sender, and none is given.
        unsafe {
            objc2_app_kit::NSApplication::sharedApplication(mtm).sendAction_to_from(
                sel!(pasteAsPlainText:),
                None,
                None,
            )
        };
    };
    let pasteboard = NSPasteboard::generalPasteboard();
    // SAFETY: The constant is always there.
    let copied = pasteboard
        .stringForType(unsafe { NSPasteboardTypeString })
        .map(|text| text.to_string());
    let plain = copied
        .as_deref()
        .map(linktree::plain_text::plain_letters)
        .filter(|plain| Some(plain) != copied.as_ref());
    let Some(plain) = plain else {
        // Nothing to change: let the web view or text view paste plain text itself.
        paste_plain_text();
        return;
    };
    let responder = window.firstResponder();
    if let Some(text_view) =
        responder.and_then(|responder| responder.downcast::<objc2_app_kit::NSTextView>().ok())
    {
        // Typed over the selection, so it can be undone, and a note gives it the note's look.
        let selection = objc2_foundation::NSRange::new(objc2_foundation::NSNotFound as usize, 0);
        // SAFETY: The text is a string, and the range asks for the selection.
        unsafe {
            objc2_app_kit::NSTextInputClient::insertText_replacementRange(
                &*text_view,
                &string(&plain),
                selection,
            );
        }
        return;
    }

    // A page needs a real paste: editors such as Google Docs only take text from one, often in a
    // frame of their own. So the plain letters are copied for a moment, pasted, and the copied
    // things put back once the page has read them.
    let kept = pasteboard_contents(&pasteboard);
    pasteboard.clearContents();
    // SAFETY: The constant is always there.
    pasteboard.setString_forType(&string(&plain), unsafe { NSPasteboardTypeString });
    // The type that clipboard managers agree on for what is only there for a moment.
    pasteboard.setString_forType(&string(""), &string("org.nspasteboard.TransientType"));
    let swapped = pasteboard.changeCount();
    paste_plain_text();
    after(1.0, move || {
        let pasteboard = NSPasteboard::generalPasteboard();
        if pasteboard.changeCount() == swapped {
            pasteboard.clearContents();
            let items: Vec<_> = kept
                .iter()
                .map(|types| {
                    let item = objc2_app_kit::NSPasteboardItem::new();
                    for (kind, data) in types {
                        item.setData_forType(data, kind);
                    }
                    objc2::runtime::ProtocolObject::from_retained(item)
                })
                .collect();
            pasteboard.writeObjects(&objc2_foundation::NSArray::from_retained_slice(&items));
        }
    });
}

/// Everything on a pasteboard, item by item, so that it can be put back.
type PasteboardContents = Vec<Vec<(Retained<NSString>, Retained<objc2_foundation::NSData>)>>;

fn pasteboard_contents(pasteboard: &NSPasteboard) -> PasteboardContents {
    let Some(items) = pasteboard.pasteboardItems() else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| {
            item.types()
                .iter()
                .filter_map(|kind| {
                    let data = item.dataForType(&kind)?;
                    Some((kind, data))
                })
                .collect()
        })
        .collect()
}

pub fn copy_text(text: &str) {
    // Tests leave the clipboard of whoever uses the Mac alone.
    if cfg!(feature = "automation") {
        println!("copied {text:?}");
        return;
    }
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: The constant is always there.
    pasteboard.setString_forType(&string(text), unsafe { NSPasteboardTypeString });
}

/// Show a message attached to a window, or on its own if there is none. The closure is given the
/// position of the chosen button, or `usize::MAX` when the message went away without one, so
/// that this never reads as the first button, which is usually the one that does something.
pub fn alert(
    window: Option<&NSWindow>,
    title: &str,
    message: &str,
    buttons: &[&str],
    accessory: Option<&NSView>,
    mtm: MainThreadMarker,
    done: impl FnOnce(usize) + 'static,
) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&string(title));
    alert.setInformativeText(&string(message));
    for button in buttons {
        alert.addButtonWithTitle(&string(button));
    }
    // Pages can open dialogs, and they must not be able to keep the app from quitting.
    alert
        .window()
        .setPreventsApplicationTerminationWhenModal(false);
    if let Some(accessory) = accessory {
        alert.setAccessoryView(Some(accessory));
        alert.layout();
        alert.window().setInitialFirstResponder(Some(accessory));
    }
    let Some(window) = window else {
        done(button_of(alert.runModal()));
        return;
    };
    let done = Cell::new(Some(done));
    let handler = RcBlock::new(move |response: isize| {
        if let Some(done) = done.take() {
            done(button_of(response));
        }
    });
    alert.beginSheetModalForWindow_completionHandler(window, Some(&handler));
}

/// The position of the button that an alert's response names.
fn button_of(response: isize) -> usize {
    usize::try_from(response - NSAlertFirstButtonReturn).unwrap_or(usize::MAX)
}

/// Run something on the main thread after a number of seconds.
pub fn after(seconds: f64, action: impl FnOnce() + 'static) {
    let action = Cell::new(Some(action));
    let block = RcBlock::new(move |_| {
        if let Some(action) = action.take() {
            action();
        }
    });
    // SAFETY: The block stays on the main thread, as that is where the timer is added.
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_repeats_block(seconds, false, &block);
    }
}

/// Open an address with whatever app the system uses for it.
pub fn open_externally(url: &str) {
    if let Some(url) = NSURL::URLWithString(&string(url)) {
        objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

define_class!(
    /// A plain view whose origin is at the top left, and which calls a closure to place whatever
    /// is inside of it.
    // SAFETY: The overridden methods have no special requirements.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSLayoutView"]
    #[ivars = RefCell<Option<Box<dyn Fn(&LayoutView)>>>]
    pub struct LayoutView;

    impl LayoutView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: This passes on the same argument.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.place_subviews();
        }
    }
);

impl LayoutView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(None));
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }

    pub fn set_layout(&self, layout: impl Fn(&LayoutView) + 'static) {
        *self.ivars().borrow_mut() = Some(Box::new(layout));
        self.place_subviews();
    }

    pub fn place_subviews(&self) {
        if let Ok(layout) = self.ivars().try_borrow() &&
            let Some(layout) = &*layout
        {
            layout(self);
        }
    }
}

/// Keep a reference to something that is only borrowed.
pub fn keep<T: Message>(object: &T) -> Retained<T> {
    object.retain()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_falls_back_to_the_system_font() {
        let font = font_from("NoSuchFont", 13.0, 0.0);
        assert_eq!(
            font.familyName().unwrap().to_string(),
            NSFont::systemFontOfSize(13.0)
                .familyName()
                .unwrap()
                .to_string()
        );
        assert_eq!(font.pointSize(), 13.0);
    }

    #[test]
    fn font_picks_the_weight() {
        // Only meaningful where ABC Areal Mono is installed.
        if NSFont::fontWithName_size(&string("ABCArealMono-Regular"), 13.0).is_none() {
            return;
        }
        assert_eq!(
            font(13.0, 0.0).fontName().to_string(),
            "ABCArealMono-Regular"
        );
        assert_eq!(
            font(13.0, 0.23).fontName().to_string(),
            "ABCArealMono-Medium"
        );
        assert_eq!(font(13.0, 0.4).fontName().to_string(), "ABCArealMono-Bold");
    }
}

/// Whether the system is set to show less motion.
pub fn reduces_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Run changes as an animation, as long as `duration` seconds.
pub fn animate(duration: f64, change: impl FnOnce()) {
    animate_with(duration, None, change);
}

/// Run changes as an animation that starts fast and settles softly, or at once if the system is
/// set to show less motion.
pub fn glide(duration: f64, change: impl FnOnce()) {
    if reduces_motion() {
        return change();
    }
    let timing =
        objc2_quartz_core::CAMediaTimingFunction::functionWithControlPoints(0.16, 1.0, 0.3, 1.0);
    animate_with(duration, Some(timing), change);
}

fn animate_with(
    duration: f64,
    timing: Option<Retained<objc2_quartz_core::CAMediaTimingFunction>>,
    change: impl FnOnce(),
) {
    let change = std::cell::Cell::new(Some(change));
    let block = block2::RcBlock::new(
        move |context: std::ptr::NonNull<objc2_app_kit::NSAnimationContext>| {
            // SAFETY: AppKit passes the context of the group.
            let context = unsafe { context.as_ref() };
            context.setDuration(duration);
            if let Some(timing) = &timing {
                context.setTimingFunction(Some(timing));
            }
            context.setAllowsImplicitAnimation(true);
            if let Some(change) = change.take() {
                change();
            }
        },
    );
    objc2_app_kit::NSAnimationContext::runAnimationGroup_completionHandler(&block, None);
}
