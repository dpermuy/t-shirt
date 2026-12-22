/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The player at the bottom of the sidebar: what plays, where, and buttons to pause it and go
//! to the previous or next track, with how loud it is above them. A collapsed sidebar has only
//! a button to play and pause, which shows the whole player in a card next to it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use linktree::NodeId;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSMenu, NSPanel, NSTextField, NSView,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::app::App;
use crate::page::{Page, Playback};
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::window::BrowserWindow;

/// The height of the player's title, source and buttons.
pub const CONTROLS_HEIGHT: f64 = 46.0;
/// The height of the visualizer above them.
pub const LEVELS_HEIGHT: f64 = 22.0;
/// How many bands the visualizer shows.
const BANDS: usize = 16;
/// How often the visualizer asks the page how loud it is, in seconds.
const LEVELS_INTERVAL: f64 = 1.0 / 15.0;

define_class!(
    /// The visualizer: a bar for each band of what plays, as loud as it is.
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSLevels"]
    #[ivars = RefCell<Vec<f64>>]
    pub struct Levels;

    impl Levels {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            let size = self.bounds().size;
            let levels = self.ivars().borrow();
            let gap = 2.0;
            let width = ((size.width - gap * (BANDS - 1) as f64) / BANDS as f64).max(1.0);
            let color = crate::theme::accent_line();
            // Resting bars, while nothing can be heard, are low and faint.
            match levels.is_empty() {
                true => color.colorWithAlphaComponent(0.35).setFill(),
                false => color.setFill(),
            }
            for band in 0..BANDS {
                let level = levels.get(band).copied().unwrap_or(0.0);
                let height = (level * size.height).max(2.0).round();
                let x = band as f64 * (width + gap);
                let bar = rect(x, size.height - height, width, height);
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 1.0, 1.0).fill();
            }
        }
    }
);

impl Levels {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(Vec::new()));
        // SAFETY: This is the right signature for `init`.
        unsafe { msg_send![super(this), init] }
    }

    fn set(&self, levels: Vec<f64>) {
        if *self.ivars().borrow() != levels {
            *self.ivars().borrow_mut() = levels;
            self.setNeedsDisplay(true);
        }
    }
}

/// The menu of the player, to show or hide the visualizer, and its one item, whose check mark
/// says whether it shows.
fn visualizer_menu(
    mtm: MainThreadMarker,
) -> (Retained<NSMenu>, Retained<objc2_app_kit::NSMenuItem>) {
    let menu = ui::menu(mtm);
    let item = ui::menu_item("Show Visualizer", true, mtm, move |_| {
        defer(move |app| {
            app.change_settings(|settings| settings.show_visualizer = !settings.show_visualizer);
            update(app);
        });
    });
    menu.addItem(&item);
    (menu, item)
}

/// What the player shows.
#[derive(Clone, Debug, PartialEq)]
struct Playing {
    node: NodeId,
    title: String,
    source: String,
    is_playing: bool,
    can_go_previous: bool,
    can_go_next: bool,
}

/// A player: in the sidebar, or in the card of a collapsed one.
pub struct Player {
    pub view: Retained<LayoutView>,
    levels: Retained<Levels>,
    menu_item: Retained<objc2_app_kit::NSMenuItem>,
    title: Retained<NSButton>,
    source: Retained<NSTextField>,
    previous: Retained<NSButton>,
    play: Retained<NSButton>,
    next: Retained<NSButton>,
    /// The window whose page plays.
    window: RefCell<Weak<BrowserWindow>>,
    node: Cell<Option<NodeId>>,
    shows_levels: Cell<bool>,
}

impl Player {
    pub fn new(mtm: MainThreadMarker) -> Rc<Player> {
        let view = LayoutView::new(mtm);
        let levels = Levels::new(mtm);
        // Right-clicking the player or its visualizer shows or hides the visualizer.
        let (menu, menu_item) = visualizer_menu(mtm);
        // SAFETY: The menu is kept by both views.
        unsafe {
            view.setMenu(Some(&menu));
            levels.setMenu(Some(&menu));
        }
        let title = NSButton::new(mtm);
        title.setBordered(false);
        title.setAlignment(objc2_app_kit::NSTextAlignment::Left);
        title.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
        let source = ui::label("", 11.0, mtm);
        source.setTextColor(Some(&crate::theme::secondary()));
        let previous = ui::icon_button("backward.fill", "Previous", mtm, |_| {});
        let play = ui::icon_button("play.fill", "Play", mtm, |_| {});
        let next = ui::icon_button("forward.fill", "Next", mtm, |_| {});
        for part in [
            &*levels as &NSView,
            &title,
            &source,
            &previous,
            &play,
            &next,
        ] {
            view.addSubview(part);
        }
        let player = Rc::new(Player {
            view,
            levels,
            menu_item,
            title,
            source,
            previous,
            play,
            next,
            window: RefCell::new(Weak::new()),
            node: Cell::new(None),
            shows_levels: Cell::new(true),
        });
        let actions: [(&NSButton, fn(&Page)); 3] = [
            (&player.previous, |page| page.skip(false)),
            (&player.play, Page::toggle_playback),
            (&player.next, |page| page.skip(true)),
        ];
        for (button, action) in actions {
            let weak = Rc::downgrade(&player);
            ui::on_action(button, move |_| {
                let weak = weak.clone();
                defer(move |_| {
                    if let Some(page) = weak.upgrade().and_then(|player| player.page()) {
                        action(&page);
                    }
                });
            });
        }
        // The title goes to the Tee that plays.
        let weak = Rc::downgrade(&player);
        ui::on_action(&player.title, move |_| {
            let weak = weak.clone();
            defer(move |app| {
                let Some(player) = weak.upgrade() else {
                    return;
                };
                let window = player.window.borrow().upgrade();
                if let (Some(window), Some(node)) = (window, player.node.get()) {
                    window.select(app, node);
                }
            });
        });
        let weak = Rc::downgrade(&player);
        player.view.set_layout(move |view| {
            if let Some(player) = weak.upgrade() {
                player.place(view.frame().size);
            }
        });
        player
    }

    /// The height the player takes: with the visualizer or without.
    pub fn height(&self) -> f64 {
        match self.shows_levels.get() {
            true => CONTROLS_HEIGHT + LEVELS_HEIGHT,
            false => CONTROLS_HEIGHT,
        }
    }

    fn place(&self, size: NSSize) {
        let width = size.width;
        let top = match self.shows_levels.get() {
            true => LEVELS_HEIGHT,
            false => 0.0,
        };
        self.levels.setHidden(!self.shows_levels.get());
        self.levels
            .setFrame(rect(12.0, 4.0, width - 24.0, LEVELS_HEIGHT - 8.0));
        let mut right = width - 8.0;
        for button in [&self.next, &self.play, &self.previous] {
            right -= 24.0;
            button.setFrame(rect(right, top + 10.0, 24.0, 24.0));
        }
        let text = (right - 14.0).max(0.0);
        self.title.setFrame(rect(10.0, top + 5.0, text, 18.0));
        self.source.setFrame(rect(10.0, top + 24.0, text, 15.0));
    }

    /// What the player shows, for tests.
    #[cfg(feature = "automation")]
    pub fn describe(&self) -> String {
        format!(
            "shown={} title={:?} source={:?} play={:?} next={} previous={} levels={:?}",
            !self.view.isHidden(),
            self.title.attributedTitle().string().to_string(),
            self.source.stringValue().to_string(),
            self.play.toolTip().map(|tip| tip.to_string()),
            self.next.isEnabled(),
            self.previous.isEnabled(),
            self.levels
                .ivars()
                .borrow()
                .iter()
                .map(|level| (level * 100.0) as i32)
                .collect::<Vec<_>>(),
        )
    }

    /// The page whose media the player shows.
    pub fn playing_page(&self) -> Option<Rc<Page>> {
        self.page()
    }

    fn page(&self) -> Option<Rc<Page>> {
        let window = self.window.borrow().upgrade()?;
        window.page(self.node.get()?)
    }

    fn show(&self, window: &Rc<BrowserWindow>, playing: &Playing, shows_levels: bool) {
        *self.window.borrow_mut() = Rc::downgrade(window);
        self.node.set(Some(playing.node));
        let title = ui::font(12.0, 0.23);
        self.title
            .setAttributedTitle(&styled(&playing.title, &title, &crate::theme::foreground()));
        self.title.setToolTip(Some(&ui::string(&playing.title)));
        self.source.setStringValue(&ui::string(&playing.source));
        let (symbol, help) = match playing.is_playing {
            true => ("pause.fill", "Pause"),
            false => ("play.fill", "Play"),
        };
        ui::set_symbol(&self.play, symbol, help);
        self.play
            .setContentTintColor(Some(&crate::theme::foreground()));
        self.previous.setEnabled(playing.can_go_previous);
        self.next.setEnabled(playing.can_go_next);
        self.menu_item.setState(match shows_levels {
            true => objc2_app_kit::NSControlStateValueOn,
            false => objc2_app_kit::NSControlStateValueOff,
        });
        if self.shows_levels.replace(shows_levels) != shows_levels {
            self.place(self.view.frame().size);
        }
        if !playing.is_playing {
            self.levels.set(Vec::new());
        }
    }
}

fn styled(
    text: &str,
    font: &objc2_app_kit::NSFont,
    color: &objc2_app_kit::NSColor,
) -> Retained<objc2_foundation::NSAttributedString> {
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName,
    };
    use objc2_foundation::{NSAttributedString, NSDictionary, NSString};
    let paragraph = objc2_app_kit::NSMutableParagraphStyle::new();
    paragraph.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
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

/// What plays in a window: the page that started playing last, or else the one paused last.
fn playing_in(window: &BrowserWindow) -> Option<(Playing, Rc<Page>)> {
    let library = window.library.borrow();
    let tree = library.tree();
    window
        .pages_list()
        .into_iter()
        .filter(|(_, page)| page.playback.get() != Playback::None)
        .max_by_key(|(_, page)| {
            (
                page.playback.get() == Playback::Playing,
                page.played_at.get(),
            )
        })
        .map(|(node, page)| {
            let report = page.media.borrow().clone();
            let label = tree.get(node).map(|node| node.label().to_owned());
            let url = tree
                .get(node)
                .map(|node| node.url.clone())
                .unwrap_or_default();
            let title = match report.title.is_empty() {
                true => label.unwrap_or_default(),
                false => report.title.clone(),
            };
            let source = match report.artist.is_empty() {
                true => linktree::site(&url),
                false => format!("{}  ·  {}", report.artist, linktree::site(&url)),
            };
            let playing = Playing {
                node,
                title,
                source,
                is_playing: page.playback.get() == Playback::Playing,
                can_go_previous: report.can_go_previous,
                can_go_next: report.can_go_next,
            };
            (playing, page.clone())
        })
}

thread_local! {
    /// The card of a collapsed sidebar's player, and whether the pointer is on it or its button.
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
    /// Asks the page that plays how loud it is, while a visualizer shows.
    static LEVELS_TIMER: RefCell<Option<Retained<objc2_foundation::NSTimer>>> =
        const { RefCell::new(None) };
}

struct Card {
    panel: Retained<NSPanel>,
    player: Rc<Player>,
    on_button: Cell<bool>,
    on_card: Cell<bool>,
}

/// Show what plays in every window, after a page said something about it.
pub fn update(app: &App) {
    let shows_levels = app.settings().show_visualizer;
    let mut listens = false;
    for window in app.windows() {
        let playing = playing_in(&window);
        match &playing {
            Some((playing, _)) => {
                window.sidebar.player.show(&window, playing, shows_levels);
                listens |= playing.is_playing && shows_levels;
            },
            None => window.sidebar.player.node.set(None),
        }
        window
            .sidebar
            .show_player(playing.as_ref().map(|(playing, _)| playing.is_playing));
        CARD.with_borrow(|card| {
            if let Some(card) = card {
                match &playing {
                    Some((playing, _)) if card.panel.isVisible() => {
                        card.player.show(&window, playing, shows_levels);
                    },
                    None => card.panel.orderOut(None),
                    _ => {},
                }
            }
        });
    }
    listen(listens);
}

/// Ask the page that plays how loud it is, many times a second, or stop.
fn listen(is_on: bool) {
    LEVELS_TIMER.with_borrow_mut(|timer| {
        match (is_on, timer.is_some()) {
            (true, false) => {
                let block =
                    block2::RcBlock::new(|_: std::ptr::NonNull<objc2_foundation::NSTimer>| {
                        if let Some(app) = App::get() {
                            ask_levels(&app);
                        }
                    });
                // SAFETY: The block takes the timer, as the method asks for.
                let new = unsafe {
                    objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                        LEVELS_INTERVAL,
                        true,
                        &block,
                    )
                };
                *timer = Some(new);
            },
            (false, true) => {
                if let Some(old) = timer.take() {
                    old.invalidate();
                }
                // Nothing to listen to: let the tap go.
                TAP.set(None);
            },
            _ => {},
        }
    });
}

thread_local! {
    /// The tap on T-Shirt's sound while the visualizer shows something playing, if the user
    /// allowed it.
    static TAP: RefCell<Option<crate::audio_tap::Tap>> = const { RefCell::new(None) };
    /// When the tap last failed to start, so that it is not tried at every tick.
    static TAP_TRIED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// How loud what plays is, at each tick of the visualizer: as the tap hears it if the user
/// allowed T-Shirt to listen, or else bars that move as if to music.
fn ask_levels(app: &App) {
    let shows_playing = app.windows().iter().any(|window| {
        window.sidebar.player.node.get().is_some() &&
            playing_in(window).is_some_and(|(playing, _)| playing.is_playing)
    });
    if !shows_playing {
        return;
    }
    let levels = match heard_levels() {
        Some(levels) => levels,
        None => moving_levels(),
    };
    for window in app.windows() {
        window.sidebar.player.levels.set(levels.clone());
    }
    CARD.with_borrow(|card| {
        if let Some(card) = card {
            card.player.levels.set(levels.clone());
        }
    });
}

/// The levels the tap hears, starting it if needed, or none if it cannot listen.
fn heard_levels() -> Option<Vec<f64>> {
    if crate::audio_tap::permission() != crate::audio_tap::Permission::Allowed {
        return None;
    }
    TAP.with_borrow_mut(|tap| {
        if tap.is_none() {
            let recently = TAP_TRIED
                .get()
                .is_some_and(|tried| tried.elapsed().as_secs_f64() < 2.0);
            if recently {
                return None;
            }
            match crate::audio_tap::Tap::start() {
                Ok(started) => *tap = Some(started),
                Err(failure) => {
                    log::info!("The visualizer cannot listen yet: {failure:?}");
                    TAP_TRIED.set(Some(std::time::Instant::now()));
                    return None;
                },
            }
        }
        tap.as_ref().map(|tap| tap.levels(BANDS))
    })
}

/// Bars that rise and fall as if to music, for when the sound itself cannot be heard.
fn moving_levels() -> Vec<f64> {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64());
    (0..BANDS)
        .map(|band| {
            let band = band as f64;
            let slow = (time * (1.3 + band * 0.17) + band * 1.7).sin();
            let fast = (time * (3.1 + band * 0.29) + band * 0.6).sin();
            let wave = 0.5 + 0.3 * slow + 0.2 * fast;
            // Lower bands are louder, as in most music.
            let tilt = 1.0 - band / BANDS as f64 * 0.55;
            (wave * tilt).clamp(0.05, 1.0)
        })
        .collect()
}

/// The pointer came onto the play button of a collapsed sidebar, or left it.
pub fn hover_button(window: &Rc<BrowserWindow>, button: &NSView, is_on: bool) {
    let Some(app) = App::get() else {
        return;
    };
    if is_on {
        crate::preview::ended();
        show_card(&app, window, button);
    }
    CARD.with_borrow(|card| {
        if let Some(card) = card {
            card.on_button.set(is_on);
        }
    });
    hide_card_later();
}

fn show_card(app: &App, window: &Rc<BrowserWindow>, button: &NSView) {
    let Some((playing, _)) = playing_in(window) else {
        return;
    };
    let mtm = app.mtm;
    CARD.with_borrow_mut(|card| {
        let card = card.get_or_insert_with(|| new_card(mtm));
        let width = 260.0;
        card.player
            .show(window, &playing, app.settings().show_visualizer);
        let height = card.player.height() + 8.0;
        let Some(ns_window) = button.window() else {
            return;
        };
        let on_screen =
            ns_window.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
        let edge = ns_window.convertRectToScreen(
            window
                .sidebar
                .view
                .convertRect_toView(window.sidebar.view.bounds(), None),
        );
        let origin = NSPoint::new(
            edge.origin.x + edge.size.width + 6.0,
            on_screen.origin.y + on_screen.size.height / 2.0 - height / 2.0,
        );
        card.panel
            .setFrame_display(NSRect::new(origin, NSSize::new(width, height)), true);
        card.player
            .view
            .setFrame(rect(0.0, 4.0, width, height - 8.0));
        card.panel.orderFront(None);
    });
}

/// Take the card away a moment after the pointer left both it and its button.
fn hide_card_later() {
    ui::after(0.35, || {
        CARD.with_borrow(|card| {
            if let Some(card) = card &&
                !card.on_button.get() &&
                !card.on_card.get()
            {
                card.panel.orderOut(None);
            }
        });
    });
}

fn new_card(mtm: MainThreadMarker) -> Card {
    // SAFETY: The panel is not released when it closes; the card keeps it.
    let panel = unsafe {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect(0.0, 0.0, 260.0, 80.0),
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setReleasedWhenClosed(false);
        panel
    };
    panel.setHasShadow(true);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
    panel.setLevel(objc2_app_kit::NSPopUpMenuWindowLevel);
    let background = NSVisualEffectView::new(mtm);
    background.setMaterial(NSVisualEffectMaterial::Popover);
    background.setState(NSVisualEffectState::Active);
    background.setWantsLayer(true);
    if let Some(layer) = background.layer() {
        layer.setCornerRadius(10.0);
        layer.setMasksToBounds(true);
    }
    let content = LayoutView::new(mtm);
    let player = Player::new(mtm);
    content.addSubview(&background);
    content.addSubview(&player.view);
    let fill = background.clone();
    content.set_layout(move |view| {
        let size = view.frame().size;
        fill.setFrame(rect(0.0, 0.0, size.width, size.height));
    });
    panel.setContentView(Some(&content));
    ui::on_hover(&content, |is_on| {
        CARD.with_borrow(|card| {
            if let Some(card) = card {
                card.on_card.set(is_on);
            }
        });
        if !is_on {
            hide_card_later();
        }
    });
    Card {
        panel,
        player,
        on_button: Cell::new(false),
        on_card: Cell::new(false),
    }
}
