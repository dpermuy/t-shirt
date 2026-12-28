/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The walkthrough of the first start, in the space where pages are shown: how Tees and
//! sub-Tees work, played out in a small sidebar, a theme and things to bring over from other
//! browsers, and what macOS has to allow, with why. Done or skipped, the window shows the start
//! page.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImageView, NSParagraphStyleAttributeName, NSTextField,
    NSUnderlineStyle, NSUnderlineStyleAttributeName, NSView, NSWorkspace,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSMutableAttributedString, NSNumber, NSRange, NSString,
    NSURL,
};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, animate, rect};
use crate::window::BrowserWindow;

/// How many steps there are.
const STEPS: usize = 5;
/// The widest the text of a step gets.
const TEXT_WIDTH: f64 = 420.0;
const ROW: f64 = 28.0;
const DEMO_WIDTH: f64 = 280.0;
const DEMO_HEIGHT: f64 = 330.0;

/// The words of each step: what it shows, and a little more about it.
const WORDS: [(&str, &str); STEPS] = [
    (
        "Pages grow\ninto Tees.",
        "Every page you open is a Tee: a row in the sidebar, where it stays until you close it. \
         Group them into projects, or leave them be.",
    ),
    (
        "Links become\nsub-Tees.",
        "Open a link and it takes its place beneath the page it came from, so you always know \
         how you got somewhere, and can go back the way you came.",
    ),
    (
        "Fold, focus,\ntake notes.",
        "Projects fold away when you are done with them. Notes sit among your pages, and \
         bookmarks you star greet you on the start page.",
    ),
    (
        "A few things\nfor macOS\nto allow.",
        "T-Shirt asks only for what it needs, and only here. Each can be changed later in \
         System Settings.",
    ),
    (
        "Make it\nyours.",
        "Pick colors for the sidebar and notes, and bring your bookmarks and passwords over \
         from the browser you used before. All of it can be changed later in Settings.",
    ),
];

pub struct Welcome {
    pub view: Retained<LayoutView>,
    stage: Retained<LayoutView>,
    step: Cell<usize>,
    /// Goes up when the step changes, so that what was planned for the old one is dropped.
    generation: Cell<u64>,
    progress: Vec<Retained<NSBox>>,
    counter: Retained<NSTextField>,
    back: Retained<NSButton>,
    next: Retained<NSButton>,
    /// The way to the sync, on the first step.
    log_in: Retained<NSButton>,
    /// What lights up behind it when the pointer is on it.
    log_in_plate: Retained<NSBox>,
    window: RefCell<Weak<BrowserWindow>>,
    /// The parts of the step that is shown, laid out by [`Self::place`].
    parts: RefCell<Parts>,
}

#[derive(Default)]
struct Parts {
    number: Option<Retained<NSTextField>>,
    title: Option<Retained<NSTextField>>,
    body: Option<Retained<NSTextField>>,
    demo: Option<Rc<Demo>>,
    /// What stands at the right instead of a demo, or below the words: themes, imports or the
    /// permissions.
    extra: Option<Retained<LayoutView>>,
    extra_height: f64,
    /// What stands below the words: what to bring over.
    aside: Option<Retained<LayoutView>>,
    aside_height: f64,
    /// What looks again, every moment, at whether something was done: allowed in System
    /// Settings, or imported.
    refreshers: Vec<Box<dyn Fn()>>,
}

impl Welcome {
    pub fn new(window: &Rc<BrowserWindow>, mtm: MainThreadMarker) -> Rc<Welcome> {
        let view = LayoutView::new(mtm);
        let fill = NSBox::new(mtm);
        fill.setBoxType(NSBoxType::Custom);
        fill.setBorderWidth(0.0);
        fill.setFillColor(&crate::theme::background());
        view.addSubview(&fill);
        let name = NSTextField::labelWithString(&ui::string("t-shirt"), mtm);
        name.setFont(Some(&ui::display_font(15.0, 0.23)));
        name.setTextColor(Some(&crate::theme::display()));
        view.addSubview(&name);
        let counter = NSTextField::labelWithString(&ui::string(""), mtm);
        counter.setFont(Some(&ui::display_font(12.0, 0.0)));
        counter.setTextColor(Some(&crate::theme::secondary()));
        counter.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        view.addSubview(&counter);
        let skip = text_button("Skip", 13.0, false, mtm);
        view.addSubview(&skip);
        let progress: Vec<_> = (0..STEPS)
            .map(|_| {
                let bar = NSBox::new(mtm);
                bar.setBoxType(NSBoxType::Custom);
                bar.setBorderWidth(0.0);
                view.addSubview(&bar);
                bar
            })
            .collect();
        let stage = LayoutView::new(mtm);
        view.addSubview(&stage);
        let back = text_button("Back", 15.0, false, mtm);
        let next = text_button("Continue", 15.0, true, mtm);
        view.addSubview(&back);
        view.addSubview(&next);
        let log_in_plate = NSBox::new(mtm);
        log_in_plate.setBoxType(NSBoxType::Custom);
        log_in_plate.setBorderWidth(0.0);
        log_in_plate.setCornerRadius(6.0);
        log_in_plate.setFillColor(&crate::theme::hover());
        // Without a layer of its own, a box that starts out see-through never appears.
        log_in_plate.setWantsLayer(true);
        log_in_plate.setAlphaValue(0.0);
        view.addSubview(&log_in_plate);
        let log_in = NSButton::new(mtm);
        log_in.setBordered(false);
        log_in.setAlignment(objc2_app_kit::NSTextAlignment::Left);
        log_in.setAttributedTitle(&log_in_title());
        view.addSubview(&log_in);
        let plate = log_in_plate.clone();
        ui::on_hover(&log_in, move |is_on| {
            animate(0.15, || plate.setAlphaValue(if is_on { 1.0 } else { 0.0 }));
        });

        let welcome = Rc::new(Welcome {
            view,
            stage,
            step: Cell::new(0),
            generation: Cell::new(0),
            progress,
            counter,
            back,
            next,
            log_in,
            log_in_plate,
            window: RefCell::new(Rc::downgrade(window)),
            parts: RefCell::default(),
        });
        for (button, change) in [(&welcome.back, -1), (&welcome.next, 1), (&skip, 0)] {
            let weak = Rc::downgrade(&welcome);
            ui::on_action(button, move |_| {
                let weak = weak.clone();
                defer(move |app| {
                    let Some(welcome) = weak.upgrade() else {
                        return;
                    };
                    let step = welcome.step.get() as isize + change;
                    match change == 0 || step >= STEPS as isize {
                        true => welcome.finish(app),
                        false => welcome.show_step(app, step.max(0) as usize),
                    }
                });
            });
        }
        let weak = Rc::downgrade(&welcome);
        ui::on_action(&welcome.log_in, move |_| {
            let weak = weak.clone();
            defer(move |app| {
                if let Some(welcome) = weak.upgrade() {
                    welcome.finish(app);
                    crate::settings::show_sync(app);
                }
            });
        });
        let weak = Rc::downgrade(&welcome);
        let parts = (name, skip, fill);
        welcome.view.set_layout(move |view| {
            let Some(welcome) = weak.upgrade() else {
                return;
            };
            let size = view.frame().size;
            let (name, skip, fill) = &parts;
            fill.setFrame(rect(0.0, 0.0, size.width, size.height));
            let margin = (size.width * 0.07).clamp(32.0, 88.0).round();
            name.setFrame(rect(margin, 30.0, 200.0, 20.0));
            skip.setFrame(rect(size.width - margin - 44.0, 29.0, 48.0, 22.0));
            welcome
                .counter
                .setFrame(rect(size.width - margin - 140.0, 32.0, 84.0, 16.0));
            let bar_width =
                ((size.width - 2.0 * margin - (STEPS - 1) as f64 * 6.0) / STEPS as f64).max(1.0);
            for (index, bar) in welcome.progress.iter().enumerate() {
                let x = margin + index as f64 * (bar_width + 6.0);
                bar.setFrame(rect(x, 62.0, bar_width, 2.0));
            }
            welcome.stage.setFrame(rect(
                margin,
                64.0,
                size.width - 2.0 * margin,
                size.height - 64.0 - 84.0,
            ));
            welcome
                .back
                .setFrame(rect(margin + 2.0, size.height - 62.0, 80.0, 28.0));
            // Where the other steps have the button to go back.
            let width = welcome.log_in.intrinsicContentSize().width.ceil();
            let width = width.min(size.width - 2.0 * margin - 170.0).max(0.0);
            welcome.log_in.setFrame(rect(margin, size.height - 60.0, width, 24.0));
            welcome.log_in_plate.setFrame(rect(
                margin - 8.0,
                size.height - 62.0,
                width + 16.0,
                28.0,
            ));
            welcome.next.setFrame(rect(
                size.width - margin - 154.0,
                size.height - 62.0,
                160.0,
                28.0,
            ));
            welcome.place();
        });
        welcome
    }

    /// Show a step, as it comes in.
    pub fn show_step(self: &Rc<Self>, app: &App, step: usize) {
        let mtm = app.mtm;
        self.step.set(step);
        self.generation.set(self.generation.get() + 1);
        for view in self.stage.subviews().iter() {
            view.removeFromSuperview();
        }
        for (index, bar) in self.progress.iter().enumerate() {
            let color = match index <= step {
                true => crate::theme::accent_line(),
                false => crate::theme::separator(),
            };
            bar.setFillColor(&color);
        }
        self.counter
            .setStringValue(&ui::string(&format!("{:02} / {:02}", step + 1, STEPS)));
        self.back.setHidden(step == 0);
        let can_log_in = crate::sync::is_available() && crate::sync::email(app).is_none();
        self.log_in.setHidden(step != 0 || !can_log_in);
        self.log_in_plate.setHidden(step != 0 || !can_log_in);
        let last = step + 1 == STEPS;
        set_text_button(
            &self.next,
            match last {
                true => "Start browsing",
                false => "Continue",
            },
            15.0,
            true,
        );

        let (title, body) = WORDS[step];
        let number = NSTextField::labelWithString(&ui::string(&format!("{:02}", step + 1)), mtm);
        number.setFont(Some(&ui::display_font(13.0, 0.23)));
        number.setTextColor(Some(&crate::theme::accent_text()));
        let title = wrapping(
            title,
            &ui::display_font(46.0, 0.23),
            &crate::theme::display(),
            2.0,
            mtm,
        );
        let body = wrapping(
            body,
            &ui::display_font(15.0, 0.0),
            &crate::theme::secondary(),
            5.0,
            mtm,
        );
        for view in [&number, &title, &body] {
            self.stage.addSubview(view);
            fade_in(view);
        }
        let mut parts = Parts {
            number: Some(number),
            title: Some(title),
            body: Some(body),
            ..Parts::default()
        };
        match step {
            0..=2 => {
                let demo = Demo::new(mtm);
                self.stage.addSubview(&demo.view);
                fade_in(&demo.view);
                parts.demo = Some(demo.clone());
                self.play(demo, step);
            },
            3 => {
                let (extra, rows) = self.permissions(mtm);
                let height = rows.len() as f64 * 112.0;
                self.stage.addSubview(&extra);
                fade_in(&extra);
                parts.extra = Some(extra);
                parts.extra_height = height;
                parts.refreshers = rows
                    .into_iter()
                    .map(|row| Box::new(move || row.refresh()) as Box<dyn Fn()>)
                    .collect();
                self.watch();
            },
            _ => {
                let personal = self.personal(app);
                for view in [&personal.extra, &personal.aside] {
                    self.stage.addSubview(view);
                    fade_in(view);
                }
                parts.extra = Some(personal.extra);
                parts.extra_height = personal.extra_height;
                parts.aside = Some(personal.aside);
                parts.aside_height = personal.aside_height;
                parts.refreshers = personal.refreshers;
                self.watch();
            },
        }
        *self.parts.borrow_mut() = parts;
        self.place();
    }

    /// Lay out the step that is shown: its words at the left, and its demo or choices at the
    /// right, or below the words where the window is narrow.
    fn place(&self) {
        let parts = self.parts.borrow();
        let size = self.stage.frame().size;
        let is_wide = size.width >= 680.0;
        let text = match is_wide {
            true => TEXT_WIDTH.min(size.width * 0.44),
            false => size.width.min(560.0),
        };
        let measure = |field: &NSTextField| {
            field
                .sizeThatFits(objc2_foundation::NSSize::new(text, 2000.0))
                .height
                .ceil()
        };
        let mut top = (size.height * 0.14).clamp(24.0, 110.0);
        let words_top = top;
        if let Some(number) = &parts.number {
            number.setFrame(rect(0.0, top, text, 18.0));
            top += 34.0;
        }
        if let Some(title) = &parts.title {
            let height = measure(title);
            title.setFrame(rect(-2.0, top, text, height));
            top += height + 22.0;
        }
        if let Some(body) = &parts.body {
            let height = measure(body);
            body.setFrame(rect(0.0, top, text, height));
            top += height + 36.0;
        }
        if let Some(aside) = &parts.aside {
            aside.setFrame(rect(0.0, top, text, parts.aside_height));
            top += parts.aside_height + 24.0;
        }
        let gap = (size.width * 0.07).clamp(40.0, 80.0);
        let right = match is_wide {
            true => (text + gap, words_top, size.width - text - gap),
            false => (0.0, top, size.width),
        };
        if let Some(demo) = &parts.demo {
            // Where there is no room beside the words or below them, the words are enough.
            demo.view
                .setHidden(!is_wide && right.1 + DEMO_HEIGHT > size.height);
            let x = match is_wide {
                true => right.0 + ((right.2 - DEMO_WIDTH) / 2.0).max(0.0),
                false => 0.0,
            };
            demo.view
                .setFrame(rect(x, right.1 - 6.0, DEMO_WIDTH, DEMO_HEIGHT));
        }
        if let Some(extra) = &parts.extra {
            let width = right.2.min(460.0);
            extra.setFrame(rect(right.0, right.1, width, parts.extra_height));
        }
    }

    /// Play a demo of a step over and over, while the step shows.
    fn play(self: &Rc<Self>, demo: Rc<Demo>, step: usize) {
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        let still = move || {
            weak.upgrade()
                .is_some_and(|welcome| welcome.generation.get() == generation)
        };
        let script: Vec<(f64, Box<dyn Fn(&Demo)>)> = match step {
            0 => vec![
                (
                    0.3,
                    Box::new(|demo: &Demo| demo.add(0, "square.stack", "Reading", true)),
                ),
                (
                    0.9,
                    Box::new(|demo: &Demo| demo.add(1, "book", "The Rust Book", false)),
                ),
                (
                    1.5,
                    Box::new(|demo: &Demo| demo.add(1, "globe", "Typography", false)),
                ),
                (
                    2.1,
                    Box::new(|demo: &Demo| demo.add(0, "square.stack", "Studio", true)),
                ),
                (
                    2.7,
                    Box::new(|demo: &Demo| demo.add(1, "globe", "Are.na", false)),
                ),
                (
                    3.3,
                    Box::new(|demo: &Demo| demo.add(1, "doc.text", "Moodboard", false)),
                ),
                (4.0, Box::new(|demo: &Demo| demo.select(2))),
                (5.0, Box::new(|demo: &Demo| demo.select(4))),
                (6.4, Box::new(|demo: &Demo| demo.clear())),
            ],
            1 => vec![
                (
                    0.2,
                    Box::new(|demo: &Demo| demo.add(0, "globe", "Typography", false)),
                ),
                (0.4, Box::new(|demo: &Demo| demo.select(0))),
                (1.0, Box::new(|demo: &Demo| demo.point(0))),
                (
                    1.6,
                    Box::new(|demo: &Demo| demo.add_under(0, 1, "globe", "Serif")),
                ),
                (2.4, Box::new(|demo: &Demo| demo.point(0))),
                (
                    3.0,
                    Box::new(|demo: &Demo| demo.add_under(0, 1, "globe", "Kerning")),
                ),
                (3.6, Box::new(|demo: &Demo| demo.select(2))),
                (4.2, Box::new(|demo: &Demo| demo.point(2))),
                (
                    4.8,
                    Box::new(|demo: &Demo| demo.add_under(2, 2, "globe", "Optical sizes")),
                ),
                (5.4, Box::new(|demo: &Demo| demo.select(3))),
                (6.6, Box::new(|demo: &Demo| demo.select(0))),
                (7.6, Box::new(|demo: &Demo| demo.clear())),
            ],
            _ => vec![
                (
                    0.2,
                    Box::new(|demo: &Demo| demo.add(0, "square.stack", "Research", true)),
                ),
                (
                    0.4,
                    Box::new(|demo: &Demo| demo.add(1, "globe", "Field notes", false)),
                ),
                (
                    0.6,
                    Box::new(|demo: &Demo| demo.add(1, "globe", "Archive", false)),
                ),
                (
                    0.8,
                    Box::new(|demo: &Demo| demo.add(1, "globe", "Interviews", false)),
                ),
                (
                    1.0,
                    Box::new(|demo: &Demo| demo.add(0, "square.stack", "Travel", true)),
                ),
                (
                    1.2,
                    Box::new(|demo: &Demo| demo.add(1, "globe", "Trains", false)),
                ),
                (2.2, Box::new(|demo: &Demo| demo.point(0))),
                (2.8, Box::new(|demo: &Demo| demo.fold(0, true))),
                (
                    3.8,
                    Box::new(|demo: &Demo| demo.insert(0, 0, "doc.text", "Ideas")),
                ),
                (4.4, Box::new(|demo: &Demo| demo.select(0))),
                (5.4, Box::new(|demo: &Demo| demo.point(1))),
                (6.0, Box::new(|demo: &Demo| demo.fold(1, false))),
                (7.6, Box::new(|demo: &Demo| demo.clear())),
            ],
        };
        let length = script.last().map_or(1.0, |(time, _)| *time) + 0.8;
        let script = Rc::new(script);
        fn run(
            script: Rc<Vec<(f64, Box<dyn Fn(&Demo)>)>>,
            demo: Rc<Demo>,
            still: Rc<dyn Fn() -> bool>,
            length: f64,
        ) {
            for index in 0..script.len() {
                let (time, _) = script[index];
                let (script, demo, still) = (script.clone(), demo.clone(), still.clone());
                ui::after(time, move || {
                    if still() {
                        (script[index].1)(&demo);
                    }
                });
            }
            let (again, demo_again, still_again) = (script.clone(), demo.clone(), still.clone());
            ui::after(length, move || {
                if still_again() {
                    run(again, demo_again, still_again, length);
                }
            });
        }
        run(script, demo, Rc::new(still), length);
    }

    /// The step of themes and imports: themes at the right, with a picture of how the one the
    /// pointer is on looks, and what to bring over below the words.
    fn personal(self: &Rc<Self>, app: &App) -> Personal {
        let mtm = app.mtm;
        let settings = app.settings();
        let view = LayoutView::new(mtm);
        let label = |text: &str, parent: &LayoutView| {
            let label = NSTextField::labelWithString(&ui::string(text), mtm);
            label.setFont(Some(&ui::display_font(13.0, 0.23)));
            label.setTextColor(Some(&crate::theme::accent_text()));
            parent.addSubview(&label);
            label
        };
        let current_colors = settings.theme_colors();
        let preview = ThemePreview::new(mtm);
        preview.show(current_colors);
        view.addSubview(&preview);
        let colors = label("Colors", &view);

        let custom = linktree::theme::CUSTOM_THEME.to_owned();
        let mut themes: Vec<(String, Option<linktree::theme::Colors>)> =
            vec![(linktree::theme::DEFAULT_THEME.to_owned(), None)];
        themes.extend(
            linktree::theme::THEMES
                .iter()
                .map(|(name, _)| (name.to_string(), linktree::theme::Colors::named(name))),
        );
        themes.push((custom.clone(), settings.custom_theme.colors()));
        let current = settings.theme.clone();
        let mut chosen = None;
        let swatches: Vec<_> = themes
            .into_iter()
            .enumerate()
            .map(|(index, (name, colors))| {
                let is_custom = name == custom;
                if name == current {
                    chosen = Some(index);
                }
                let button = NSButton::new(mtm);
                button.setBordered(false);
                button.setImage(Some(&crate::settings::swatch(colors, is_custom)));
                button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
                button.setAttributedTitle(&styled(
                    &format!("  {name}"),
                    &ui::display_font(13.0, 0.0),
                    &crate::theme::foreground(),
                    0.0,
                ));
                button.setAlignment(objc2_app_kit::NSTextAlignment::Left);
                // The picture shows the theme the pointer is on, and the chosen one again when
                // it leaves.
                let shown = preview.clone();
                ui::on_hover(&button, move |is_on| {
                    shown.show(match is_on {
                        true => colors,
                        false => current_colors,
                    });
                });
                let weak = Rc::downgrade(self);
                ui::on_action(&button, move |_| {
                    let (weak, name) = (weak.clone(), name.clone());
                    defer(move |app| {
                        app.change_settings(|settings| {
                            // A custom theme not made yet starts from the colors shown.
                            if is_custom && settings.custom_theme.colors().is_none() {
                                let start =
                                    settings.theme_colors().unwrap_or(linktree::theme::Colors {
                                        background: linktree::theme::Rgb(0x2b, 0x2d, 0x31),
                                        foreground: linktree::theme::Rgb(0xee, 0xee, 0xee),
                                        accent: linktree::theme::Rgb(0x9a, 0x55, 0xa3),
                                    });
                                settings.custom_theme = linktree::theme::CustomTheme::new(start);
                            }
                            settings.theme = name.clone();
                        });
                        // The step is drawn again, in the new colors.
                        if let Some(welcome) = weak.upgrade() {
                            welcome.show_step(app, 4);
                        }
                    });
                });
                view.addSubview(&button);
                button
            })
            .collect();
        let chosen_check = check(mtm);
        chosen_check.setHidden(chosen.is_none());
        view.addSubview(&chosen_check);

        // The colors of a custom theme, to change one by one, once it is chosen.
        let is_custom = current == custom;
        let wells = [(); 3].map(|()| objc2_app_kit::NSColorWell::new(mtm));
        let well_names: Vec<_> = ["Background", "Foreground", "Accent"]
            .into_iter()
            .map(|name| {
                let label = NSTextField::labelWithString(&ui::string(name), mtm);
                label.setFont(Some(&ui::display_font(12.0, 0.0)));
                label.setTextColor(Some(&crate::theme::secondary()));
                label
            })
            .collect();
        crate::settings::show_theme_colors(&wells, settings.custom_theme.colors());
        for (well, name) in wells.iter().zip(&well_names) {
            well.setHidden(!is_custom);
            name.setHidden(!is_custom);
            view.addSubview(well);
            view.addSubview(name);
            let (all, shown) = (wells.clone(), preview.clone());
            ui::on_action(well, move |_| {
                let Some(colors) = crate::settings::well_colors(&all) else {
                    return;
                };
                shown.show(Some(colors));
                defer(move |app| {
                    app.change_settings(|settings| {
                        settings.custom_theme = linktree::theme::CustomTheme::new(colors);
                        settings.theme = linktree::theme::CUSTOM_THEME.to_owned();
                    });
                });
            });
        }

        // What to bring over, below the words.
        let aside = LayoutView::new(mtm);
        let bring = label("Bring over", &aside);
        let bookmarks = plain_button("Import bookmarks", mtm);
        ui::on_action(&bookmarks, |sender| {
            let Some(button) = sender.downcast_ref::<NSButton>() else {
                return;
            };
            let menu = ui::menu(button.mtm());
            for (index, browser) in crate::bookmark_import::browsers().into_iter().enumerate() {
                let item = ui::menu_item(
                    &format!("From {}", browser.name),
                    true,
                    button.mtm(),
                    move |_| {
                        crate::bookmark_import::import(index);
                    },
                );
                menu.addItem(&item);
            }
            let below = objc2_foundation::NSPoint::new(6.0, button.frame().size.height + 4.0);
            menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(button));
        });
        let passwords = plain_button("Import passwords", mtm);
        ui::on_action(&passwords, |sender| {
            if let Some(window) = sender
                .downcast_ref::<NSView>()
                .and_then(|view| view.window())
            {
                crate::settings::import_passwords(&window);
            }
        });
        let bookmarks_check = check(mtm);
        let passwords_check = check(mtm);
        for part in [
            &*bookmarks as &NSView,
            &passwords,
            &bookmarks_check,
            &passwords_check,
        ] {
            aside.addSubview(part);
        }
        let refresh_imports = {
            let (bookmarks_check, passwords_check) =
                (bookmarks_check.clone(), passwords_check.clone());
            move || {
                let Some(app) = App::get() else {
                    return;
                };
                let has_bookmarks = {
                    let library = app.library.borrow();
                    let tree = library.tree();
                    tree.bookmarks()
                        .is_some_and(|folder| !tree.children(Some(folder)).is_empty())
                };
                bookmarks_check.setHidden(!has_bookmarks);
                passwords_check.setHidden(crate::passwords::saved(&app).is_empty());
            }
        };
        refresh_imports();
        aside.set_layout(move |view| {
            let width = view.frame().size.width;
            bring.setFrame(rect(0.0, 0.0, width, 18.0));
            // Borderless buttons draw their words a little to the left of their edge, so they
            // start a little to the right, in line with the label; checks hang in the margin.
            bookmarks.setFrame(rect(2.0, 26.0, 240.0, 26.0));
            passwords.setFrame(rect(2.0, 56.0, 240.0, 26.0));
            bookmarks_check.setFrame(rect(-24.0, 31.0, 16.0, 16.0));
            passwords_check.setFrame(rect(-24.0, 61.0, 16.0, 16.0));
        });

        let columns = 2;
        let rows = swatches.len().div_ceil(columns);
        let preview_height = 150.0;
        let grid_top = preview_height + 28.0 + 28.0;
        let wells_top = grid_top + rows as f64 * 26.0 + 16.0;
        let extra_height = wells_top + 56.0;
        view.set_layout(move |view| {
            let width = view.frame().size.width;
            preview.setFrame(rect(0.0, 0.0, width, preview_height));
            colors.setFrame(rect(0.0, preview_height + 28.0, width, 18.0));
            let column = (width / columns as f64).floor();
            for (index, swatch) in swatches.iter().enumerate() {
                let x = (index % columns) as f64 * column;
                let y = grid_top + (index / columns) as f64 * 26.0;
                swatch.setFrame(rect(x - 2.0, y, column, 22.0));
                if Some(index) == chosen {
                    chosen_check.setFrame(rect(x - 22.0, y + 3.0, 16.0, 16.0));
                }
            }
            let well_width = (width / 3.0).floor();
            for (index, (well, name)) in wells.iter().zip(&well_names).enumerate() {
                let x = index as f64 * well_width;
                well.setFrame(rect(x, wells_top, 44.0, 24.0));
                name.setFrame(rect(x, wells_top + 30.0, well_width, 16.0));
            }
        });
        Personal {
            extra: view,
            extra_height,
            aside,
            aside_height: 84.0,
            refreshers: vec![Box::new(refresh_imports)],
        }
    }

    /// The step of what macOS has to allow.
    fn permissions(
        self: &Rc<Self>,
        mtm: MainThreadMarker,
    ) -> (Retained<LayoutView>, Vec<Rc<PermissionRow>>) {
        let view = LayoutView::new(mtm);
        let rows: Vec<_> = Permission::ALL
            .into_iter()
            .map(|permission| {
                let row = PermissionRow::new(permission, mtm);
                view.addSubview(&row.view);
                row.refresh();
                row
            })
            .collect();
        let placed = rows.clone();
        view.set_layout(move |view| {
            let width = view.frame().size.width;
            for (index, row) in placed.iter().enumerate() {
                row.view
                    .setFrame(rect(0.0, index as f64 * 112.0, width, 104.0));
            }
        });
        (view, rows)
    }

    /// Look again at what was done while the step shows, for permissions given in System
    /// Settings and imports that finished.
    fn watch(self: &Rc<Self>) {
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        ui::after(1.5, move || {
            let Some(welcome) = weak.upgrade() else {
                return;
            };
            if welcome.generation.get() != generation {
                return;
            }
            for refresh in &welcome.parts.borrow().refreshers {
                refresh();
            }
            welcome.watch();
        });
    }

    /// Done, or skipped: the window shows the start page, and the walkthrough never again.
    fn finish(&self, app: &App) {
        self.generation.set(self.generation.get() + 1);
        app.change_settings(|settings| settings.welcomed = true);
        if let Some(window) = self.window.borrow().upgrade() {
            window.end_welcome(app);
        }
    }
}

/// What the step of themes and imports is made of.
struct Personal {
    extra: Retained<LayoutView>,
    extra_height: f64,
    aside: Retained<LayoutView>,
    aside_height: f64,
    refreshers: Vec<Box<dyn Fn()>>,
}

objc2::define_class!(
    /// A picture of how a theme looks: a sidebar with rows, one of them chosen, and a page
    /// with the start page's name and field, in the theme's colors.
    // SAFETY: The overridden methods have no special requirements, and this does not implement
    // `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSThemePreview"]
    #[ivars = Cell<Option<linktree::theme::Colors>>]
    struct ThemePreview;

    impl ThemePreview {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: objc2_foundation::NSRect) {
            self.draw();
        }
    }
);

impl ThemePreview {
    fn new(mtm: MainThreadMarker) -> Retained<ThemePreview> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(None));
        // SAFETY: This is the right signature for `init`.
        unsafe { objc2::msg_send![super(this), init] }
    }

    /// Show a theme, or the system's colors for none.
    fn show(&self, colors: Option<linktree::theme::Colors>) {
        use objc2::DefinedClass;
        self.ivars().set(colors);
        self.setNeedsDisplay(true);
    }

    fn draw(&self) {
        use objc2::DefinedClass;
        use objc2_app_kit::NSBezierPath;
        let size = self.bounds().size;
        let colors = self.ivars().get();
        let color =
            |rgb: Option<linktree::theme::Rgb>, system: Retained<NSColor>, alpha: f64| match rgb {
                Some(rgb) => crate::theme::ns_color(rgb, alpha),
                None => system.colorWithAlphaComponent(alpha),
            };
        let background = color(
            colors.map(|c| c.background),
            NSColor::windowBackgroundColor(),
            1.0,
        );
        let text = color(colors.map(|c| c.text()), NSColor::labelColor(), 1.0);
        let display = color(colors.map(|c| c.foreground), NSColor::labelColor(), 1.0);
        let accent = color(
            colors.map(|c| c.accent_line()),
            NSColor::controlAccentColor(),
            1.0,
        );
        let selection = color(colors.map(|c| c.accent), NSColor::controlAccentColor(), 0.3);
        let frame = rect(0.5, 0.5, size.width - 1.0, size.height - 1.0);
        let outline = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, 10.0, 10.0);
        background.setFill();
        outline.fill();
        // The sidebar, a little apart from the page.
        let sidebar = (size.width * 0.34).floor();
        text.colorWithAlphaComponent(0.05).setFill();
        NSBezierPath::fillRect(rect(1.0, 1.0, sidebar, size.height - 2.0));
        text.colorWithAlphaComponent(0.18).setFill();
        NSBezierPath::fillRect(rect(sidebar, 1.0, 1.0, size.height - 2.0));
        for (row, width) in [0.7, 0.55, 0.62, 0.45].into_iter().enumerate() {
            let y = 22.0 + row as f64 * 24.0;
            if row == 1 {
                selection.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    rect(8.0, y - 6.0, sidebar - 16.0, 20.0),
                    5.0,
                    5.0,
                )
                .fill();
            }
            text.colorWithAlphaComponent(0.9).setFill();
            NSBezierPath::bezierPathWithOvalInRect(rect(16.0, y + 1.0, 6.0, 6.0)).fill();
            text.colorWithAlphaComponent(0.55).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                rect(28.0, y + 1.0, (sidebar - 44.0) * width, 6.0),
                3.0,
                3.0,
            )
            .fill();
        }
        // The page: the name, set large, and the field below it, underlined in the accent.
        let left = sidebar + 22.0;
        // SAFETY: The keys are constants, and the values have the types that they need.
        let name = unsafe {
            NSAttributedString::new_with_attributes(
                &ui::string("t-shirt"),
                &NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                    &[
                        &*ui::display_font(26.0, 0.23) as &AnyObject,
                        &*display as &AnyObject,
                    ],
                ),
            )
        };
        objc2_app_kit::NSAttributedStringNSStringDrawing::drawAtPoint(
            &*name,
            objc2_foundation::NSPoint::new(left, 28.0),
        );
        text.colorWithAlphaComponent(0.45).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            rect(left, 80.0, (size.width - left - 24.0) * 0.6, 6.0),
            3.0,
            3.0,
        )
        .fill();
        accent.setFill();
        NSBezierPath::fillRect(rect(left, 96.0, size.width - left - 24.0, 1.5));
        text.colorWithAlphaComponent(0.18).setStroke();
        outline.setLineWidth(1.0);
        outline.stroke();
    }
}

/// A check mark in the accent's color, for what was done.
fn check(mtm: MainThreadMarker) -> Retained<NSImageView> {
    let check = NSImageView::new(mtm);
    check.setImage(ui::symbol("checkmark", 12.0).as_deref());
    check.setContentTintColor(Some(&crate::theme::accent_line()));
    check
}

/// A button that is only words, in the color of text.
fn plain_button(title: &str, mtm: MainThreadMarker) -> Retained<NSButton> {
    let button = NSButton::new(mtm);
    button.setBordered(false);
    button.setAttributedTitle(&styled(
        title,
        &ui::display_font(15.0, 0.0),
        &crate::theme::foreground(),
        0.0,
    ));
    button.setAlignment(objc2_app_kit::NSTextAlignment::Left);
    button
}

/// A small sidebar that acts out how Tees work.
struct Demo {
    view: Retained<LayoutView>,
    highlight: Retained<NSBox>,
    pointer: Retained<NSBox>,
    rows: RefCell<Vec<DemoRow>>,
    selected: Cell<Option<usize>>,
}

struct DemoRow {
    view: Retained<LayoutView>,
    arrow: Retained<NSImageView>,
    depth: usize,
    has_children: Cell<bool>,
    is_folded: Cell<bool>,
}

impl Demo {
    fn new(mtm: MainThreadMarker) -> Rc<Demo> {
        let view = LayoutView::new(mtm);
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(12.0);
            layer.setMasksToBounds(true);
        }
        let fill = NSBox::new(mtm);
        fill.setBoxType(NSBoxType::Custom);
        fill.setBorderWidth(0.0);
        fill.setFillColor(&crate::theme::hover());
        view.addSubview(&fill);
        let highlight = NSBox::new(mtm);
        highlight.setBoxType(NSBoxType::Custom);
        highlight.setBorderWidth(0.0);
        highlight.setCornerRadius(6.0);
        highlight.setFillColor(&crate::theme::selection());
        highlight.setAlphaValue(0.0);
        view.addSubview(&highlight);
        let pointer = NSBox::new(mtm);
        pointer.setBoxType(NSBoxType::Custom);
        pointer.setBorderWidth(0.0);
        pointer.setCornerRadius(6.0);
        pointer.setFillColor(&crate::theme::accent_line());
        pointer.setAlphaValue(0.0);
        view.addSubview(&pointer);
        let demo = Rc::new(Demo {
            view,
            highlight,
            pointer,
            rows: RefCell::default(),
            selected: Cell::new(None),
        });
        let weak = Rc::downgrade(&demo);
        demo.view.set_layout(move |view| {
            let size = view.frame().size;
            fill.setFrame(rect(0.0, 0.0, size.width, size.height));
            if let Some(demo) = weak.upgrade() {
                demo.place(false);
            }
        });
        demo
    }

    fn row(&self, depth: usize, symbol: &str, title: &str) -> DemoRow {
        let mtm = self.view.mtm();
        let view = LayoutView::new(mtm);
        view.setWantsLayer(true);
        let arrow = NSImageView::new(mtm);
        arrow.setImage(ui::symbol("circle.fill", 3.0).as_deref());
        arrow.setContentTintColor(Some(&crate::theme::secondary()));
        let icon = NSImageView::new(mtm);
        icon.setImage(ui::symbol(symbol, 12.0).as_deref());
        icon.setContentTintColor(Some(&crate::theme::foreground()));
        let label = NSTextField::labelWithString(&ui::string(title), mtm);
        // SAFETY: The constant is always there.
        label.setFont(Some(&ui::font(13.0, unsafe {
            objc2_app_kit::NSFontWeightMedium
        })));
        label.setTextColor(Some(&crate::theme::foreground()));
        label.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
        for part in [&*arrow as &NSView, &icon, &label] {
            view.addSubview(part);
        }
        let placed = arrow.clone();
        view.set_layout(move |view| {
            let width = view.frame().size.width;
            placed.setFrame(rect(0.0, 5.0, 16.0, 18.0));
            icon.setFrame(rect(20.0, 4.0, 20.0, 20.0));
            label.setFrame(rect(46.0, 5.0, width - 50.0, 18.0));
        });
        view.setAlphaValue(0.0);
        self.view.addSubview(&view);
        DemoRow {
            view,
            arrow,
            depth,
            has_children: Cell::new(false),
            is_folded: Cell::new(false),
        }
    }

    /// A row at the end.
    fn add(&self, depth: usize, symbol: &str, title: &str, has_children: bool) {
        let row = self.row(depth, symbol, title);
        row.has_children.set(has_children);
        self.rows.borrow_mut().push(row);
        self.place(true);
    }

    /// A row at a place among the others.
    fn insert(&self, index: usize, depth: usize, symbol: &str, title: &str) {
        let row = self.row(depth, symbol, title);
        {
            let mut rows = self.rows.borrow_mut();
            let index = index.min(rows.len());
            rows.insert(index, row);
        }
        if let Some(selected) = self.selected.get().filter(|selected| *selected >= index) {
            self.selected.set(Some(selected + 1));
        }
        self.place(true);
    }

    /// A row beneath another, after the rows already beneath it, as a link opens.
    fn add_under(&self, parent: usize, depth: usize, symbol: &str, title: &str) {
        let index = {
            let rows = self.rows.borrow();
            let Some(parent_row) = rows.get(parent) else {
                return;
            };
            parent_row.has_children.set(true);
            let parent_depth = parent_row.depth;
            rows.iter()
                .enumerate()
                .skip(parent + 1)
                .find(|(_, row)| row.depth <= parent_depth)
                .map_or(rows.len(), |(index, _)| index)
        };
        self.insert(index, depth, symbol, title);
    }

    fn select(&self, index: usize) {
        self.selected.set(Some(index));
        self.place(true);
    }

    /// Fold the rows beneath a row away, or bring them back.
    fn fold(&self, index: usize, is_folded: bool) {
        if let Some(row) = self.rows.borrow().get(index) {
            row.is_folded.set(is_folded);
        }
        self.place(true);
    }

    /// Show the pointer at a row's arrow or title, as if clicking.
    fn point(&self, index: usize) {
        let frame = {
            let rows = self.rows.borrow();
            let Some(row) = rows.get(index) else {
                return;
            };
            row.view.frame()
        };
        let x = frame.origin.x + frame.size.width * 0.55;
        let y = frame.origin.y + frame.size.height / 2.0 - 6.0;
        self.pointer.setFrame(rect(x, y + 14.0, 12.0, 12.0));
        animate(0.35, || {
            self.pointer.setAlphaValue(0.9);
            self.pointer.setFrame(rect(x, y, 12.0, 12.0));
        });
        let pointer = self.pointer.clone();
        ui::after(0.55, move || {
            animate(0.3, || pointer.setAlphaValue(0.0));
        });
    }

    /// Fade every row away, to start again.
    fn clear(&self) {
        let rows: Vec<_> = self.rows.borrow_mut().drain(..).collect();
        self.selected.set(None);
        animate(0.35, || {
            for row in &rows {
                row.view.setAlphaValue(0.0);
            }
            self.highlight.setAlphaValue(0.0);
        });
        ui::after(0.4, move || {
            for row in rows {
                row.view.removeFromSuperview();
            }
        });
    }

    /// Put every row in its place, gliding there if `animated`.
    fn place(&self, animated: bool) {
        let width = self.view.frame().size.width;
        let rows = self.rows.borrow();
        let mut top = 16.0;
        let mut hidden_below: Option<usize> = None;
        let mut frames = Vec::new();
        for row in rows.iter() {
            let is_hidden = hidden_below.is_some_and(|depth| row.depth > depth);
            if !is_hidden {
                hidden_below = None;
            }
            if !is_hidden && row.is_folded.get() {
                hidden_below = Some(row.depth);
            }
            let x = 12.0 + row.depth as f64 * 16.0;
            let frame = rect(x, top, width - x - 12.0, ROW);
            frames.push((is_hidden, frame));
            if !is_hidden {
                top += ROW;
            }
        }
        let selected = self.selected.get();
        let change = || {
            for (row, (is_hidden, frame)) in rows.iter().zip(&frames) {
                let symbol = match (row.has_children.get(), row.is_folded.get()) {
                    (true, true) => "chevron.right",
                    (true, false) => "chevron.down",
                    (false, _) => "circle.fill",
                };
                let size = match row.has_children.get() {
                    true => 9.0,
                    false => 3.0,
                };
                row.arrow.setImage(ui::symbol(symbol, size).as_deref());
                row.view.setAlphaValue(match is_hidden {
                    true => 0.0,
                    false => 1.0,
                });
                // Folded rows slide up under the row they are beneath.
                let mut frame = *frame;
                if *is_hidden {
                    frame.origin.y -= ROW;
                }
                row.view.setFrame(frame);
            }
            match selected.and_then(|index| frames.get(index)) {
                Some((false, frame)) => {
                    self.highlight.setFrame(rect(
                        8.0,
                        frame.origin.y + 1.0,
                        width - 16.0,
                        ROW - 2.0,
                    ));
                    self.highlight.setAlphaValue(1.0);
                },
                _ => self.highlight.setAlphaValue(0.0),
            }
        };
        match animated {
            true => animate(0.35, change),
            false => change(),
        }
    }
}

/// What macOS has to allow, and why.
#[derive(Clone, Copy)]
enum Permission {
    Audio,
    Files,
    DefaultBrowser,
}

impl Permission {
    const ALL: [Permission; 3] = [
        Permission::Audio,
        Permission::Files,
        Permission::DefaultBrowser,
    ];

    fn words(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Permission::Audio => (
                "Listen to T-Shirt's sound",
                "So that the visualizer in the player moves with what plays. T-Shirt hears only \
                 its own pages, never other apps.",
                "Allow",
            ),
            Permission::Files => (
                "Full Disk Access",
                "So that T-Shirt can read the bookmarks of Safari and Firefox when you import \
                 them. macOS keeps those private otherwise.",
                "Open Settings",
            ),
            Permission::DefaultBrowser => (
                "Default browser",
                "So that links you click in other apps open in T-Shirt, as new Tees.",
                "Make Default",
            ),
        }
    }

    fn is_allowed(self) -> bool {
        match self {
            Permission::Audio => {
                crate::audio_tap::permission() == crate::audio_tap::Permission::Allowed
            },
            Permission::Files => {
                // Safari's folder is one that only Full Disk Access opens.
                let safari = dirs_home().join("Library/Safari");
                !safari.exists() || std::fs::read_dir(&safari).is_ok()
            },
            Permission::DefaultBrowser => {
                let Some(url) = NSURL::URLWithString(&ui::string("https://example.com")) else {
                    return false;
                };
                let workspace = NSWorkspace::sharedWorkspace();
                let default = workspace.URLForApplicationToOpenURL(&url);
                let own = objc2_foundation::NSBundle::mainBundle().bundleURL();
                default
                    .and_then(|url| url.path())
                    .zip(own.path())
                    .is_some_and(|(default, own)| default.to_string() == own.to_string())
            },
        }
    }

    fn ask(self, row: Weak<PermissionRow>) {
        match self {
            Permission::Audio => crate::audio_tap::ask(move |_| {
                if let Some(row) = row.upgrade() {
                    row.refresh();
                }
            }),
            Permission::Files => {
                let address =
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";
                if let Some(url) = NSURL::URLWithString(&ui::string(address)) {
                    NSWorkspace::sharedWorkspace().openURL(&url);
                }
            },
            Permission::DefaultBrowser => {
                let own = objc2_foundation::NSBundle::mainBundle().bundleURL();
                let workspace = NSWorkspace::sharedWorkspace();
                // macOS asks the user to confirm; the step looks again every moment for the answer.
                drop(row);
                workspace.setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                    &own,
                    &ui::string("http"),
                    None,
                );
            },
        }
    }
}

fn dirs_home() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
}

/// A permission, why it is needed, and a button to give it, or a note that it is given.
struct PermissionRow {
    view: Retained<LayoutView>,
    permission: Permission,
    button: Retained<NSButton>,
    status: Retained<NSTextField>,
    done: Retained<NSImageView>,
}

impl PermissionRow {
    fn new(permission: Permission, mtm: MainThreadMarker) -> Rc<PermissionRow> {
        let (title, why, action) = permission.words();
        let view = LayoutView::new(mtm);
        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Custom);
        line.setBorderWidth(0.0);
        line.setFillColor(&crate::theme::separator());
        let heading = NSTextField::labelWithString(&ui::string(title), mtm);
        heading.setFont(Some(&ui::display_font(17.0, 0.23)));
        heading.setTextColor(Some(&crate::theme::foreground()));
        let text = wrapping(
            why,
            &ui::display_font(13.0, 0.0),
            &crate::theme::secondary(),
            3.0,
            mtm,
        );
        let button = text_button(action, 14.0, true, mtm);
        let status = NSTextField::labelWithString(&ui::string("Allowed"), mtm);
        status.setFont(Some(&ui::display_font(14.0, 0.23)));
        status.setTextColor(Some(&crate::theme::accent_text()));
        let done = check(mtm);
        for part in [&*line as &NSView, &heading, &text, &button, &status, &done] {
            view.addSubview(part);
        }
        let row = Rc::new(PermissionRow {
            view,
            permission,
            button,
            status,
            done,
        });
        let weak = Rc::downgrade(&row);
        ui::on_action(&row.button, move |_| {
            if let Some(row) = weak.upgrade() {
                row.permission.ask(Rc::downgrade(&row));
            }
        });
        let (button, status, done) = (row.button.clone(), row.status.clone(), row.done.clone());
        row.view.set_layout(move |view| {
            let width = view.frame().size.width;
            line.setFrame(rect(0.0, 0.0, width, 1.0));
            // The action shares the heading's line, so that the reason has the whole width.
            heading.setFrame(rect(0.0, 16.0, width - 130.0, 22.0));
            button.setFrame(rect(width - 140.0, 14.0, 146.0, 26.0));
            done.setFrame(rect(width - 140.0, 20.0, 16.0, 16.0));
            status.setFrame(rect(width - 118.0, 18.0, 118.0, 20.0));
            text.setFrame(rect(0.0, 44.0, width, 58.0));
        });
        row
    }

    fn refresh(&self) {
        let is_allowed = self.permission.is_allowed();
        self.button.setHidden(is_allowed);
        self.status.setHidden(!is_allowed);
        self.done.setHidden(!is_allowed);
    }
}

/// Let a view come in: fade it in and up a little.
fn fade_in(view: &NSView) {
    view.setWantsLayer(true);
    view.setAlphaValue(0.0);
    let view = objc2::Message::retain(view);
    ui::after(0.02, move || {
        let frame = view.frame();
        view.setFrame(rect(
            frame.origin.x,
            frame.origin.y + 10.0,
            frame.size.width,
            frame.size.height,
        ));
        animate(0.45, || {
            view.setAlphaValue(1.0);
            view.setFrame(frame);
        });
    });
}

/// Text that wraps, with room between its lines.
pub(crate) fn wrapping(
    text: &str,
    font: &NSFont,
    color: &NSColor,
    spacing: f64,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let field = NSTextField::wrappingLabelWithString(&ui::string(""), mtm);
    field.setAttributedStringValue(&styled(text, font, color, spacing));
    field.setSelectable(false);
    field
}

/// The question about other Macs, with its answer underlined in the accent, as a link.
fn log_in_title() -> Retained<NSAttributedString> {
    let title = NSMutableAttributedString::new();
    let font = ui::display_font(13.0, 0.0);
    let question = "Already use T-Shirt on another Mac? ";
    title.appendAttributedString(&styled(question, &font, &crate::theme::secondary(), 0.0));
    let start = title.length();
    title.appendAttributedString(&styled("Log In", &font, &crate::theme::accent_text(), 0.0));
    let line = NSNumber::new_isize(NSUnderlineStyle::Single.0);
    let range = NSRange::new(start, title.length() - start);
    // SAFETY: The key is a constant that takes a number, and the range is within the title.
    unsafe { title.addAttribute_value_range(NSUnderlineStyleAttributeName, &line, range) };
    Retained::into_super(title)
}

/// A button that is only words: the accent's, when it is the one to press.
pub(crate) fn text_button(
    title: &str,
    size: f64,
    is_main: bool,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let button = NSButton::new(mtm);
    button.setBordered(false);
    set_text_button(&button, title, size, is_main);
    button
}

fn set_text_button(button: &NSButton, title: &str, size: f64, is_main: bool) {
    let (weight, color) = match is_main {
        true => (0.23, crate::theme::accent_text()),
        false => (0.0, crate::theme::secondary()),
    };
    button.setAttributedTitle(&styled(title, &ui::display_font(size, weight), &color, 0.0));
    button.setAlignment(match is_main {
        true => objc2_app_kit::NSTextAlignment::Right,
        false => objc2_app_kit::NSTextAlignment::Left,
    });
}

pub(crate) fn styled(
    text: &str,
    font: &NSFont,
    color: &NSColor,
    spacing: f64,
) -> Retained<NSAttributedString> {
    let paragraph = objc2_app_kit::NSMutableParagraphStyle::new();
    paragraph.setLineSpacing(spacing);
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
