/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Where the sidebar and the page area are, and how they move: the sidebar slides in and out,
//! and in full screen the page area takes the whole screen while the sidebar waits past the left
//! edge, to float over the page when the pointer goes there.

use std::rc::Rc;
use std::time::Instant;

use objc2_app_kit::{
    NSEvent, NSTextView, NSView, NSWindowOrderingMode,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::{BrowserWindow, RAIL_WIDTH, SIDEBAR_SLIDE, STRIP_HEIGHT, Window};
use crate::app::App;
use crate::ui::{self, rect};

/// The space around the sidebar while it floats over the page.
const FLOAT_GAP: f64 = 8.0;
const FLOAT_RADIUS: f64 = 12.0;
/// How long the floating sidebar takes to come and go, in seconds.
const FLOAT_TIME: f64 = 0.26;

/// Where the sidebar is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidebarPlace {
    /// Next to the page, with its whole width.
    Wide,
    /// Next to the page, as a column of icons.
    Rail,
    /// Past the left edge of the screen, in full screen.
    Away,
}

/// A slide that is under way.
#[derive(Clone, Copy)]
pub(super) struct Slide {
    from_width: f64,
    from_fullness: f64,
    to: SidebarPlace,
    started: Instant,
    duration: f64,
    /// Where the window seems to go from and to, on the way into full screen and out of it.
    frames: Option<(NSRect, NSRect)>,
}

fn between(from: f64, to: f64, part: f64) -> f64 {
    from + (to - from) * part
}

impl BrowserWindow {
    pub fn sidebar_place(&self) -> SidebarPlace {
        match (self.is_full.get(), self.sidebar_collapsed.get()) {
            (true, _) if self.is_pinned.get() => SidebarPlace::Wide,
            (true, _) => SidebarPlace::Away,
            (false, true) => SidebarPlace::Rail,
            (false, false) => SidebarPlace::Wide,
        }
    }

    fn width_at(&self, place: SidebarPlace) -> f64 {
        match place {
            SidebarPlace::Wide => self.sidebar_width.get(),
            SidebarPlace::Rail => RAIL_WIDTH,
            SidebarPlace::Away => 0.0,
        }
    }

    pub fn is_sidebar_collapsed(&self) -> bool {
        self.sidebar_place() == SidebarPlace::Rail
    }

    pub fn is_sidebar_sliding(&self) -> bool {
        self.slide.get().is_some()
    }

    fn is_floating(&self) -> bool {
        self.sidebar_pane.isDescendantOf(&self.float)
    }

    /// Put the sidebar in the view that floats over the page, or next to the page.
    fn set_floating(&self, floats: bool) {
        let pane = &self.sidebar_pane;
        if let Some(layer) = pane.layer() {
            layer.setCornerRadius(if floats { FLOAT_RADIUS } else { 0.0 });
            layer.setMasksToBounds(floats);
        }
        match floats {
            true if !self.is_floating() => {
                let height = self.root.frame().size.height;
                self.float.setFrame(rect(
                    -self.sidebar_width.get() - 40.0,
                    FLOAT_GAP,
                    self.sidebar_width.get(),
                    (height - 2.0 * FLOAT_GAP).max(0.0),
                ));
                super::fill(&self.float, pane);
            },
            // SAFETY: The view is not used.
            false if self.is_floating() || unsafe { pane.superview() }.is_none() => {
                pane.setFrame(rect(0.0, 0.0, 0.0, self.split.frame().size.height));
                let first = self.split.subviews().firstObject();
                self.split.addSubview_positioned_relativeTo(
                    pane,
                    NSWindowOrderingMode::Below,
                    first.as_deref(),
                );
            },
            _ => {},
        }
        if !floats {
            self.is_peeking.set(false);
            self.float.setHidden(true);
        }
        if let Some(app) = App::get() {
            self.set_transparency(&app.settings());
        }
    }

    /// Whether the sidebar has to be solid, as the page is behind it.
    pub(super) fn is_sidebar_solid(&self) -> bool {
        self.is_floating()
    }

    /// Put the sidebar and the page area where they belong, at once.
    pub(super) fn show_sidebar(&self) {
        let place = self.sidebar_place();
        self.slide.set(None);
        self.is_strip_allowed.set(true);
        self.sidebar.layout_width.set(0.0);
        let width = self.width_at(place);
        let is_away = place == SidebarPlace::Away;
        self.fullness.set(if is_away { 1.0 } else { 0.0 });
        let was_peeking = self.is_peeking.get();
        self.set_floating(is_away);
        if is_away && !was_peeking {
            self.float.setHidden(true);
        }
        self.set_sidebar_look(width);
        self.split.adjustSubviews();
        if !is_away {
            self.split.setPosition_ofDividerAtIndex(width, 0);
        }
        self.sidebar_placed.set(true);
        self.content.place_subviews();
    }

    /// What goes with a width of the sidebar: how much the top bar shows, and how far down the
    /// page starts under it. The bar is whole while the sidebar is narrower than the window's
    /// buttons, which stand on it, and gone before the sidebar is wide.
    fn set_sidebar_look(&self, width: f64) {
        const WHOLE_BELOW: f64 = 90.0;
        const GONE_ABOVE: f64 = 170.0;
        let shown = match self.is_strip_allowed.get() {
            true => {
                ((GONE_ABOVE - width) / (GONE_ABOVE - WHOLE_BELOW)).clamp(0.0, 1.0) *
                    (1.0 - self.fullness.get())
            },
            false => 0.0,
        };
        self.strip.setAlphaValue(shown);
        self.strip.setHidden(shown == 0.0);
        let top = (STRIP_HEIGHT * shown).round();
        if self.page_top.replace(top) != top {
            self.content.place_subviews();
        }
    }

    pub fn sidebar_resized(&self) {
        if self.sidebar_placed.get() &&
            self.sidebar_place() == SidebarPlace::Wide &&
            !self.is_sidebar_sliding()
        {
            let width = self.sidebar.view.frame().size.width;
            if width >= super::MIN_SIDEBAR_WIDTH {
                self.sidebar_width.set(width);
            }
        }
    }

    pub(super) fn toggle_sidebar(self: &Rc<Self>, app: &App) {
        if self.is_full.get() {
            // In full screen, the sidebar stays next to the page or goes away.
            self.is_pinned.set(!self.is_pinned.get());
            self.is_strip_allowed.set(false);
            self.slide(SIDEBAR_SLIDE, None);
            return;
        }
        self.sidebar_collapsed.set(!self.sidebar_collapsed.get());
        self.slide(SIDEBAR_SLIDE, None);
        app.save_windows();
    }

    /// Slide the sidebar to where it belongs now. Every frame, the page takes the rest of the
    /// width and lays itself out again, as when the window is resized, and the top bar, the rows
    /// and the buttons take the look that goes with the sidebar's width then, so that nothing
    /// jumps. A slide that is under way turns around where it is.
    fn slide(self: &Rc<Self>, duration: f64, frames: Option<(NSRect, NSRect)>) {
        let to = self.sidebar_place();
        if ui::reduces_motion() || !self.sidebar_placed.get() {
            if let Some((_, frame)) = frames {
                self.end_growth(frame);
            }
            self.show_sidebar();
            return;
        }
        let from_width = match self.is_floating() {
            // The page makes room below the floating sidebar, or for one that is not there yet.
            true if self.is_peeking.get() => 0.0,
            true => {
                self.set_floating(false);
                0.0
            },
            false => self.sidebar_pane.frame().size.width,
        };
        let is_under_way = self.is_sidebar_sliding();
        self.slide.set(Some(Slide {
            from_width,
            from_fullness: self.fullness.get(),
            to,
            started: Instant::now(),
            duration,
            frames,
        }));
        if is_under_way {
            return;
        }
        let window = Rc::downgrade(self);
        let timer_block =
            block2::RcBlock::new(move |timer: std::ptr::NonNull<objc2_foundation::NSTimer>| {
                let goes_on = window.upgrade().is_some_and(|window| window.slide_on());
                if !goes_on {
                    // SAFETY: AppKit passes the timer that fired.
                    unsafe { timer.as_ref() }.invalidate();
                }
            });
        // SAFETY: The block takes the timer, as the method asks for.
        let timer = unsafe {
            objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(
                1.0 / 120.0,
                true,
                &timer_block,
            )
        };
        // Also while a menu is open or the window is being dragged.
        // SAFETY: The mode is a constant of AppKit.
        unsafe {
            objc2_foundation::NSRunLoop::currentRunLoop()
                .addTimer_forMode(&timer, objc2_foundation::NSRunLoopCommonModes);
        }
    }

    /// Take the next step of the slide. Returns whether there are more.
    fn slide_on(&self) -> bool {
        let Some(slide) = self.slide.get() else {
            return false;
        };
        let progress = (slide.started.elapsed().as_secs_f64() / slide.duration).min(1.0);
        // Fast at first, then settling softly.
        let eased = 1.0 - (1.0 - progress).powi(4);
        if let Some((from, to)) = slide.frames {
            self.place_root(rect(
                between(from.origin.x, to.origin.x, eased).round(),
                between(from.origin.y, to.origin.y, eased).round(),
                between(from.size.width, to.size.width, eased).round(),
                between(from.size.height, to.size.height, eased).round(),
            ));
        }
        let to_width = self.width_at(slide.to);
        let to_fullness = f64::from(u8::from(slide.to == SidebarPlace::Away));
        self.fullness
            .set(between(slide.from_fullness, to_fullness, eased));
        let width = between(slide.from_width, to_width, eased).round();
        self.place_sidebar_edge(width, slide.from_width.max(to_width));
        if progress < 1.0 {
            return true;
        }
        if let Some((_, to)) = slide.frames {
            self.end_growth(to);
        }
        self.show_sidebar();
        false
    }

    /// Put the sidebar's edge at a width while it slides, with the page next to it. Its buttons
    /// are placed for `layout_width`, so that the edge goes over them.
    fn place_sidebar_edge(&self, width: f64, layout_width: f64) {
        let size = self.split.frame().size;
        let divider = self.split.dividerThickness().min(width);
        if !self.is_floating() {
            self.sidebar.layout_width.set(layout_width);
            self.sidebar_pane
                .setFrame(rect(0.0, 0.0, width, size.height));
        }
        self.content.setFrame(rect(
            width + divider,
            0.0,
            (size.width - width - divider).max(0.0),
            size.height,
        ));
        self.set_sidebar_look(width);
    }

    /// Keep the panes as wide and high as a window that changes its size during a slide.
    pub fn fill_split(&self) {
        let size = self.split.frame().size;
        if !self.is_floating() {
            let width = self.sidebar_pane.frame().size.width;
            self.sidebar_pane
                .setFrameSize(NSSize::new(width, size.height));
        }
        let left = self.content.frame().origin.x;
        self.content
            .setFrameSize(NSSize::new((size.width - left).max(0.0), size.height));
    }

    /// Anything that needs the whole sidebar also expands it, or in full screen, brings it over
    /// the page for a while.
    pub fn need_sidebar(self: &Rc<Self>, app: &App) {
        match self.sidebar_place() {
            SidebarPlace::Wide => {},
            SidebarPlace::Rail => self.toggle_sidebar(app),
            SidebarPlace::Away => self.peek(1.4),
        }
    }

    // Full screen

    pub(super) fn is_full_screen(&self) -> bool {
        self.is_full.get()
    }

    pub fn will_enter_full_screen(&self) {
        self.windowed_frame.set(Some(self.ns.frame()));
        self.is_strip_allowed
            .set(self.sidebar_place() == SidebarPlace::Rail);
        self.is_full.set(true);
        self.is_pinned.set(false);
        self.place_top_buttons();
    }

    pub fn will_exit_full_screen(&self) {
        self.is_full.set(false);
        self.is_strip_allowed
            .set(self.sidebar_place() == SidebarPlace::Rail);
    }

    /// The window is in full screen or out of it, or could not get there.
    pub fn full_screen_ended(&self, is_full: bool) {
        self.is_full.set(is_full);
        if let Some((_, to)) = self.slide.get().and_then(|slide| slide.frames) {
            // It ended before the last step.
            self.end_growth(to);
        }
        self.show_frame(true);
        self.free_frame(false);
        self.show_sidebar();
        self.place_top_buttons();
        if !is_full {
            self.windowed_frame.set(None);
        }
    }

    /// Grow into the whole screen, or shrink back to the window's place, as long as macOS takes
    /// to change to the other space.
    pub fn animate_full_screen(self: &Rc<Self>, is_entering: bool, duration: f64) {
        let from = self.ns.frame();
        let to = match is_entering {
            // As much of the screen as is below the camera, where there is one.
            true => self.ns.screen().map(|screen| {
                let mut frame = screen.frame();
                frame.size.height -= screen.safeAreaInsets().top.ceil();
                frame
            }),
            false => self.windowed_frame.get(),
        };
        let mut style = self.ns.styleMask();
        style.set(NSWindowStyleMask::FullScreen, is_entering);
        let to = to.unwrap_or(from);
        self.free_frame(true);
        self.show_frame(false);
        self.ns.setStyleMask(style);
        // The window has the size of the screen all the while, and its contents grow or shrink in
        // it. Changing the size of the window for every frame would show it before its contents
        // have followed. Changing the style can also move the window.
        self.ns
            .setFrame_display(if is_entering { to } else { from }, false);
        self.place_root(from);
        self.ns.displayIfNeeded();
        self.slide(duration, Some((from, to)));
    }

    /// Put everything in the window at a place on the screen, as if the window were there.
    fn place_root(&self, frame: NSRect) {
        let window = self.ns.frame().origin;
        self.root.setFrame(rect(
            frame.origin.x - window.x,
            frame.origin.y - window.y,
            frame.size.width,
            frame.size.height,
        ));
    }

    /// The contents are where the window is to be: put the window there too.
    fn end_growth(&self, frame: NSRect) {
        self.ns.setFrame_display(frame, false);
        self.place_root_in_window();
        self.show_frame(true);
        self.ns.displayIfNeeded();
    }

    /// Let the contents fill the window, below its title bar if there is one.
    fn place_root_in_window(&self) {
        let window = self.ns.frame();
        let content = self.ns.contentRectForFrameRect(window);
        self.root.setFrame(rect(
            content.origin.x - window.origin.x,
            content.origin.y - window.origin.y,
            content.size.width,
            content.size.height,
        ));
    }

    /// Show what belongs to the window itself, or only its contents. While these grow or shrink,
    /// its background would cover the rest of the screen, and its buttons and title would
    /// stand in the corner.
    fn show_frame(&self, shows: bool) {
        use objc2_app_kit::{NSColor, NSWindowButton};
        self.ns.setOpaque(shows);
        let background = match shows {
            true => NSColor::windowBackgroundColor(),
            false => NSColor::clearColor(),
        };
        self.ns.setBackgroundColor(Some(&background));
        let has_title =
            App::get().is_some_and(|app| app.library.borrow().settings().show_title_bar);
        self.ns.setTitleVisibility(match shows && has_title {
            true => NSWindowTitleVisibility::Visible,
            false => NSWindowTitleVisibility::Hidden,
        });
        for kind in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(button) = self.ns.standardWindowButton(kind) {
                button.setHidden(!shows);
            }
        }
    }

    /// Let the window go over the menu bar, which macOS keeps windows from otherwise.
    fn free_frame(&self, is_free: bool) {
        if let Some(window) = self.ns.downcast_ref::<Window>() {
            window.set_free(is_free);
        }
    }

    /// The buttons at the top of the sidebar make room for the window's own, which full screen
    /// does not have.
    pub(super) fn place_top_buttons(&self) {
        let has_title_bar =
            App::get().is_some_and(|app| app.library.borrow().settings().show_title_bar);
        self.sidebar
            .set_has_title_bar(has_title_bar || self.is_full.get());
    }

    // The floating sidebar

    /// Bring the sidebar over the page, until the pointer has left it, but for at least as many
    /// seconds.
    pub fn peek(self: &Rc<Self>, at_least: f64) {
        if self.sidebar_place() != SidebarPlace::Away ||
            self.is_sidebar_sliding() ||
            self.is_peeking.replace(true)
        {
            return;
        }
        let size = NSSize::new(
            self.sidebar_width.get(),
            (self.root.frame().size.height - 2.0 * FLOAT_GAP).max(0.0),
        );
        let hidden = NSRect::new(NSPoint::new(-size.width - 40.0, FLOAT_GAP), size);
        if self.float.isHidden() {
            self.float.setFrame(hidden);
            self.float.setHidden(false);
        }
        let float = self.float.clone();
        ui::glide(FLOAT_TIME, move || {
            float.setFrameOrigin(NSPoint::new(FLOAT_GAP, FLOAT_GAP));
        });
        self.watch_peek(at_least);
    }

    fn watch_peek(self: &Rc<Self>, seconds: f64) {
        let window = Rc::downgrade(self);
        ui::after(seconds, move || {
            let Some(window) = window.upgrade().filter(|window| window.is_peeking.get()) else {
                return;
            };
            match window.is_sidebar_used() {
                true => window.watch_peek(0.15),
                false => window.end_peek(),
            }
        });
    }

    /// Whether the pointer is on the floating sidebar or something is typed into it.
    fn is_sidebar_used(&self) -> bool {
        const SLACK: f64 = 14.0;
        let point = self
            .root
            .convertPoint_fromView(self.ns.mouseLocationOutsideOfEventStream(), None);
        let is_typed_into = self
            .ns
            .firstResponder()
            .and_then(|responder| responder.downcast::<NSTextView>().ok())
            .is_some_and(|text| text.isDescendantOf(&self.sidebar_pane));
        point.x < self.sidebar_width.get() + FLOAT_GAP + SLACK && point.x >= 0.0 ||
            is_typed_into ||
            NSEvent::pressedMouseButtons() != 0
    }

    fn end_peek(self: &Rc<Self>) {
        self.is_peeking.set(false);
        let float = self.float.clone();
        let left = -self.sidebar_width.get() - 40.0;
        ui::glide(FLOAT_TIME, move || {
            float.setFrameOrigin(NSPoint::new(left, FLOAT_GAP));
        });
        let window = Rc::downgrade(self);
        ui::after(FLOAT_TIME, move || {
            if let Some(window) = window.upgrade() &&
                !window.is_peeking.get()
            {
                window.float.setHidden(true);
            }
        });
    }

    /// Hear the pointer come to the left edge of the screen.
    pub(super) fn watch_edge(self: &Rc<Self>, edge: &NSView) {
        let window = Rc::downgrade(self);
        ui::on_hover(edge, move |is_on| {
            if let Some(window) = window.upgrade().filter(|_| is_on) {
                window.peek(0.4);
            }
        });
    }
}
