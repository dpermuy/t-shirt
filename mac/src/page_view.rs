/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The view that Servo draws a page into.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use dpi::PhysicalSize;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSCursor,
    NSDragOperation, NSDraggingInfo, NSEvent, NSEventModifierFlags, NSPasteboardTypeFileURL,
    NSTextInputClient, NSTrackingArea, NSTrackingAreaOptions, NSURLNSPasteboardSupport, NSView,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSPoint, NSRange,
    NSRangePointer, NSRect, NSSize, NSString, NSURL,
};
use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, DisplayHandle, RawDisplayHandle, RawWindowHandle,
    WindowHandle,
};
use servo::{
    ClipboardAction, Code, Cursor, DevicePoint, ImeEvent, InputEvent, Key, KeyState, KeyboardEvent,
    Location, Modifiers, MouseButton, MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent,
    MouseMoveEvent, NamedCursor, RenderingContext, Theme, WebView, WheelDelta, WheelEvent,
    WheelMode, WindowRenderingContext,
};

use crate::run_loop::{defer, wake};
use crate::{keys, ui};

/// How far one notch of a mouse wheel scrolls.
const LINE_HEIGHT: f64 = 40.0;

pub struct State {
    webview: RefCell<Option<WebView>>,
    /// Whether a text field in the page has the focus, and where it is.
    editable: Cell<Option<NSRect>>,
    /// Text that an input method is still working on, such as a dead key or Japanese.
    marked: RefCell<String>,
    /// Set when an input method took care of the current key press.
    used_by_input_method: Cell<bool>,
    cursor: RefCell<Retained<NSCursor>>,
    /// Whether the last click asked for links to open without showing them.
    clicked_for_background: Cell<bool>,
    /// What the left mouse button currently stands for.
    pressed: Cell<MouseButton>,
}

define_class!(
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSPageView"]
    #[ivars = State]
    pub struct PageView;

    impl PageView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            self.ivars().webview.borrow().is_some()
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            self.with(|webview| webview.set_focused(true));
            true
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            self.with(|webview| webview.set_focused(false));
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: This passes on the same argument.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.update_size();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn did_change_backing_properties(&self) {
            self.update_size();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_appearance(&self) {
            self.update_theme();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: There are no arguments.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for area in self.trackingAreas() {
                self.removeTrackingArea(&area);
            }
            let options = NSTrackingAreaOptions::MouseMoved |
                NSTrackingAreaOptions::MouseEnteredAndExited |
                NSTrackingAreaOptions::CursorUpdate |
                NSTrackingAreaOptions::ActiveInKeyWindow |
                NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: The view is the owner, and understands these events.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _: &NSEvent) {
            self.ivars().cursor.borrow().set();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.mouse_is_at(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.mouse_is_at(event);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.mouse_is_at(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.send(InputEvent::MouseLeftViewport(
                MouseLeftViewportEvent::default(),
            ));
            NSCursor::arrowCursor().set();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars()
                .clicked_for_background
                .set(ui::has_command(event));
            // Holding down ⌃ is the other way to right-click on a Mac.
            let is_secondary = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Control);
            let button = match is_secondary {
                true => MouseButton::Secondary,
                false => MouseButton::Primary,
            };
            self.ivars().pressed.set(button);
            self.mouse_button(event, button, MouseButtonAction::Down);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.mouse_button(event, self.ivars().pressed.get(), MouseButtonAction::Up);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.ivars().clicked_for_background.set(false);
            self.mouse_button(event, MouseButton::Secondary, MouseButtonAction::Down);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.mouse_button(event, MouseButton::Secondary, MouseButtonAction::Up);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.ivars()
                .clicked_for_background
                .set(event.buttonNumber() == 2);
            self.other_mouse_button(event, MouseButtonAction::Down);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.other_mouse_button(event, MouseButtonAction::Up);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let factor = match event.hasPreciseScrollingDeltas() {
                true => self.scale(),
                false => self.scale() * LINE_HEIGHT,
            };
            let delta = WheelDelta {
                x: event.scrollingDeltaX() * factor,
                y: event.scrollingDeltaY() * factor,
                z: 0.0,
                mode: WheelMode::DeltaPixel,
            };
            if delta.x == 0.0 && delta.y == 0.0 {
                return;
            }
            // The system already turns the direction when shift is held down.
            self.send(InputEvent::Wheel(WheelEvent::new(
                delta,
                self.device_point(event).into(),
                Modifiers::empty(),
            )));
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            let point = self.device_point(event);
            let change = 1.0 + event.magnification() as f32;
            self.with(|webview| webview.adjust_pinch_zoom(change, point));
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let state = self.ivars();
            state.clicked_for_background.set(false);
            if state.editable.get().is_some() {
                // Keys mean something to an input method until it is done with its text.
                let was_composing = !state.marked.borrow().is_empty();
                state.used_by_input_method.set(was_composing);
                self.interpretKeyEvents(&NSArray::from_slice(&[event]));
                if state.used_by_input_method.get() {
                    return;
                }
            }
            self.send(InputEvent::Keyboard(keys::keyboard_event(event)));
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            if self.ivars().marked.borrow().is_empty() {
                self.send(InputEvent::Keyboard(keys::keyboard_event(event)));
            }
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            if let Some(event) = keys::modifier_event(event) {
                self.send(InputEvent::Keyboard(event));
            }
        }

        #[unsafe(method(cut:))]
        fn cut(&self, _: Option<&AnyObject>) {
            self.send(InputEvent::EditingAction(ClipboardAction::Cut));
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _: Option<&AnyObject>) {
            self.send(InputEvent::EditingAction(ClipboardAction::Copy));
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _: Option<&AnyObject>) {
            self.send(InputEvent::EditingAction(ClipboardAction::Paste));
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _: Option<&AnyObject>) {
            self.send_shortcut("a", Code::KeyA, Modifiers::META);
        }

        #[unsafe(method(undo:))]
        fn undo(&self, _: Option<&AnyObject>) {
            self.send_shortcut("z", Code::KeyZ, Modifiers::META);
        }

        #[unsafe(method(redo:))]
        fn redo(&self, _: Option<&AnyObject>) {
            self.send_shortcut("z", Code::KeyZ, Modifiers::META | Modifiers::SHIFT);
        }

        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.perform_drag_(info)
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for PageView {}

    // SAFETY: The methods have the right signatures.
    unsafe impl NSTextInputClient for PageView {
        #[unsafe(method(insertText:replacementRange:))]
        unsafe fn insert_text(&self, text: &AnyObject, replacement: NSRange) {
            let text = plain_text(text);
            let state = self.ivars();
            let was_composing = !state.marked.take().is_empty();
            let replaces = replacement.location != NSNotFound as usize && replacement.length > 0;
            let is_typed = !was_composing && !replaces && is_current_key(self.mtm(), &text);
            if is_typed {
                // The page gets to see this as a key press.
                state.used_by_input_method.set(false);
                return;
            }
            state.used_by_input_method.set(true);
            if replaces && !was_composing {
                // Holding down a key lets the user pick an accent for what was just typed.
                self.send(InputEvent::Ime(ImeEvent::DeleteSurrounding {
                    before: 1,
                    after: 0,
                }));
            }
            self.send(InputEvent::Ime(ImeEvent::Commit(text)));
        }

        #[unsafe(method(doCommandBySelector:))]
        unsafe fn do_command(&self, _: Sel) {
            // Keys such as the arrows do this. Servo handles them as key presses.
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        unsafe fn set_marked_text(&self, text: &AnyObject, selected: NSRange, _: NSRange) {
            let text = plain_text(text);
            let state = self.ivars();
            state.used_by_input_method.set(true);
            let range = byte_range(&text, selected);
            *state.marked.borrow_mut() = text.clone();
            self.send(InputEvent::Ime(ImeEvent::Update(text, range)));
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            let text = self.ivars().marked.take();
            if !text.is_empty() {
                self.send(InputEvent::Ime(ImeEvent::Commit(text)));
            }
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            // The menu for accents only comes up if there is something before the cursor.
            NSRange::new(1, 0)
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            match self.ivars().marked.borrow().encode_utf16().count() {
                0 => NSRange::new(NSNotFound as usize, 0),
                length => NSRange::new(0, length),
            }
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            !self.ivars().marked.borrow().is_empty()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        unsafe fn attributed_substring(
            &self,
            _: NSRange,
            _: NSRangePointer,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        unsafe fn first_rect(&self, _: NSRange, _: NSRangePointer) -> NSRect {
            let field = self.ivars().editable.get().unwrap_or(NSRect::ZERO);
            let in_window = self.convertRect_toView(field, None);
            self.window()
                .map_or(in_window, |window| window.convertRectToScreen(in_window))
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index(&self, _: NSPoint) -> usize {
            NSNotFound as usize
        }
    }
);

impl PageView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(State {
            webview: RefCell::default(),
            editable: Cell::default(),
            marked: RefCell::default(),
            used_by_input_method: Cell::default(),
            cursor: RefCell::new(NSCursor::arrowCursor()),
            clicked_for_background: Cell::default(),
            pressed: Cell::new(MouseButton::Primary),
        });
        // SAFETY: This is the right signature for `init`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        // SAFETY: The constant is always there.
        this.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        this
    }

    /// Create the surface that Servo draws on. The view has to be in a window already.
    pub fn create_context(&self) -> WindowRenderingContext {
        let view = NonNull::from(self).cast();
        // SAFETY: The surface holds on to the view itself.
        let (display, window) = unsafe {
            (
                DisplayHandle::borrow_raw(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
                WindowHandle::borrow_raw(RawWindowHandle::AppKit(AppKitWindowHandle::new(view))),
            )
        };
        let context = WindowRenderingContext::new(display, window, self.device_size())
            .expect("Could not create a surface to draw pages on");
        let _ = context.make_current();
        context
    }

    /// Change which page gets the input.
    pub fn set_webview(&self, webview: Option<WebView>) {
        let state = self.ivars();
        state.editable.set(None);
        state.marked.take();
        let has_focus = self.has_focus();
        if let Some(webview) = state.webview.replace(webview) {
            webview.set_focused(false);
        }
        self.set_cursor(&Cursor::default());
        self.update_size();
        self.update_theme();
        self.with(|webview| {
            webview.set_focused(has_focus);
            self.set_cursor(&webview.cursor());
        });
    }

    fn has_focus(&self) -> bool {
        self.window()
            .and_then(|window| window.firstResponder())
            .is_some_and(|responder| std::ptr::addr_eq(&*responder, self))
    }

    fn with(&self, action: impl FnOnce(&WebView)) {
        let webview = self.ivars().webview.borrow().clone();
        if let Some(webview) = webview {
            action(&webview);
            wake();
        }
    }

    pub fn send(&self, event: InputEvent) {
        self.with(|webview| {
            webview.notify_input_event(event);
        });
    }

    fn send_shortcut(&self, key: &str, code: Code, modifiers: Modifiers) {
        for state in [KeyState::Down, KeyState::Up] {
            self.send(InputEvent::Keyboard(KeyboardEvent::new_without_event(
                state,
                Key::Character(key.to_owned()),
                code,
                Location::Standard,
                modifiers,
                false,
                false,
            )));
        }
    }

    fn mouse_is_at(&self, event: &NSEvent) {
        let point = self.device_point(event);
        self.send(InputEvent::MouseMove(MouseMoveEvent::new(point.into())));
    }

    /// A button other than the first two. Some mice have buttons for going back and forward.
    fn other_mouse_button(&self, event: &NSEvent, action: MouseButtonAction) {
        let number = event.buttonNumber();
        if !matches!(number, 3 | 4) {
            let button = match number {
                2 => MouseButton::Auxiliary,
                other => MouseButton::Other(other as u16),
            };
            return self.mouse_button(event, button, action);
        }
        if action == MouseButtonAction::Down {
            let window = self.window();
            defer(move |app| {
                if let Some(window) = window.and_then(|window| app.window_for(&window)) {
                    window.traverse(app, number == 3);
                }
            });
        }
    }

    fn mouse_button(&self, event: &NSEvent, button: MouseButton, action: MouseButtonAction) {
        if action == MouseButtonAction::Down &&
            !self.has_focus() &&
            let Some(window) = self.window()
        {
            window.makeFirstResponder(Some(self));
        }
        let point = self.device_point(event);
        self.send(InputEvent::MouseButton(MouseButtonEvent::new(
            action,
            button,
            point.into(),
        )));
    }

    fn scale(&self) -> f64 {
        self.window()
            .map_or(2.0, |window| window.backingScaleFactor())
    }

    fn device_point(&self, event: &NSEvent) -> DevicePoint {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let scale = self.scale();
        DevicePoint::new((point.x * scale) as f32, (point.y * scale) as f32)
    }

    /// Convert from the coordinates that Servo uses.
    pub fn view_rect(&self, rect: servo::DeviceIntRect) -> NSRect {
        let scale = self.scale();
        let length = |value: i32| f64::from(value) / scale;
        ui::rect(
            length(rect.min.x),
            length(rect.min.y),
            length(rect.width()),
            length(rect.height()),
        )
    }

    pub fn device_size(&self) -> PhysicalSize<u32> {
        let size = self.frame().size;
        let length = |value: f64| ((value * self.scale()).round() as u32).max(1);
        PhysicalSize::new(length(size.width), length(size.height))
    }

    pub fn device_scale(&self) -> f32 {
        self.scale() as f32
    }

    pub fn theme(&self) -> Theme {
        // SAFETY: The constants are always there.
        let names = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
        // The app's, not the view's: private windows look dark, but their pages need not.
        let best = objc2_app_kit::NSApplication::sharedApplication(self.mtm())
            .effectiveAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&names));
        match best {
            Some(name) if *name == *names[1] => Theme::Dark,
            _ => Theme::Light,
        }
    }

    fn update_size(&self) {
        let size = self.device_size();
        let scale = self.device_scale();
        // Very small sizes happen while the window is being put together.
        if size.width < 10 || size.height < 10 {
            return;
        }
        self.with(|webview| {
            webview.set_hidpi_scale_factor(euclid::Scale::new(scale));
            webview.resize(size);
        });
    }

    fn update_theme(&self) {
        let theme = self.theme();
        self.with(|webview| webview.notify_theme_change(theme));
    }

    /// Tell whether a text field of the page has the focus.
    pub fn set_editable(&self, field: Option<NSRect>) {
        self.ivars().editable.set(field);
        if field.is_none() &&
            !self.ivars().marked.take().is_empty() &&
            let Some(context) = self.inputContext()
        {
            context.discardMarkedText();
        }
    }

    pub fn is_background_click(&self) -> bool {
        self.ivars().clicked_for_background.get()
    }

    pub fn set_cursor(&self, cursor: &Cursor) {
        let cursor = to_ns_cursor(cursor);
        *self.ivars().cursor.borrow_mut() = cursor.clone();
        let Some(window) = self.window() else {
            return;
        };
        let point = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
        let is_inside = self.mouse_inRect(point, self.bounds());
        if is_inside && window.isKeyWindow() {
            cursor.set();
        }
    }
}

/// Whether text is what the key that is being pressed normally types.
fn is_current_key(mtm: MainThreadMarker, text: &str) -> bool {
    objc2_app_kit::NSApplication::sharedApplication(mtm)
        .currentEvent()
        .filter(|event| event.r#type() == objc2_app_kit::NSEventType::KeyDown)
        .and_then(|event| event.characters())
        .is_some_and(|characters| characters.to_string() == text)
}

/// Input methods provide text with or without formatting.
fn plain_text(text: &AnyObject) -> String {
    if let Some(text) = text.downcast_ref::<NSAttributedString>() {
        return text.string().to_string();
    }
    text.downcast_ref::<NSString>()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// Convert a range of UTF-16 units to one of bytes.
fn byte_range(text: &str, range: NSRange) -> Option<(usize, usize)> {
    if range.location == NSNotFound as usize {
        return None;
    }
    let to_bytes = |units: usize| {
        let mut remaining = units;
        text.chars()
            .take_while(|character| {
                let fits = remaining >= character.len_utf16();
                remaining = remaining.saturating_sub(character.len_utf16());
                fits
            })
            .map(char::len_utf8)
            .sum()
    };
    Some((
        to_bytes(range.location),
        to_bytes(range.location + range.length),
    ))
}

#[allow(deprecated)] // The replacements need macOS 15.
fn to_ns_cursor(cursor: &Cursor) -> Retained<NSCursor> {
    let cursor = match cursor {
        Cursor::Named(cursor) => cursor,
        Cursor::Image(cursor) => {
            let hotspot = &cursor.metadata().hotspot;
            let hotspot = NSPoint::new(f64::from(hotspot.0), f64::from(hotspot.1));
            return crate::icons::to_ns_image(cursor.image())
                .map(|image| NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, hotspot))
                .unwrap_or_else(NSCursor::arrowCursor);
        },
    };
    match cursor {
        NamedCursor::Pointer => NSCursor::pointingHandCursor(),
        NamedCursor::ContextMenu => NSCursor::contextualMenuCursor(),
        NamedCursor::Crosshair | NamedCursor::Cell => NSCursor::crosshairCursor(),
        NamedCursor::Text => NSCursor::IBeamCursor(),
        NamedCursor::VerticalText => NSCursor::IBeamCursorForVerticalLayout(),
        NamedCursor::Alias => NSCursor::dragLinkCursor(),
        NamedCursor::Copy => NSCursor::dragCopyCursor(),
        NamedCursor::Grab | NamedCursor::Move | NamedCursor::AllScroll => {
            NSCursor::openHandCursor()
        },
        NamedCursor::Grabbing => NSCursor::closedHandCursor(),
        NamedCursor::NoDrop | NamedCursor::NotAllowed => NSCursor::operationNotAllowedCursor(),
        NamedCursor::EResize |
        NamedCursor::WResize |
        NamedCursor::EwResize |
        NamedCursor::ColResize => NSCursor::resizeLeftRightCursor(),
        NamedCursor::NResize |
        NamedCursor::SResize |
        NamedCursor::NsResize |
        NamedCursor::RowResize => NSCursor::resizeUpDownCursor(),
        _ => NSCursor::arrowCursor(),
    }
}

/// The parts of the methods above that return early, which the macro does not allow.
impl PageView {
    fn perform_drag_(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
        let url = NSURL::URLFromPasteboard(&info.draggingPasteboard())
            .and_then(|url| url.filePathURL())
            .and_then(|url| url.absoluteString())
            .and_then(|url| url::Url::parse(&url.to_string()).ok());
        let Some(url) = url else {
            return false;
        };
        self.with(|webview| webview.load(url));
        true
    }
}
