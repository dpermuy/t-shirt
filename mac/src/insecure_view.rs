/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! What is shown instead of a site that offers no secure connection, until the user chooses to
//! go on to it anyway or to go back.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_foundation::NSSize;
use url::Url;

use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};
use crate::welcome::{text_button, wrapping};

const WIDTH: f64 = 560.0;

pub fn new(mtm: MainThreadMarker) -> Retained<LayoutView> {
    let view = LayoutView::new(mtm);
    view.setHidden(true);
    view
}

/// Show the warning for `url`, the plain address that could not be loaded securely, in the
/// theme's colors.
pub fn show(view: &LayoutView, url: &Url, mtm: MainThreadMarker) {
    for subview in view.subviews().iter() {
        subview.removeFromSuperview();
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    let mark = ui::label("Not secure", 13.0, mtm);
    mark.setFont(Some(&ui::display_font(13.0, 0.23)));
    mark.setTextColor(Some(&crate::theme::accent_text()));
    let title = wrapping(
        &format!("{host} has no\nsecure connection."),
        &ui::display_font(40.0, 0.23),
        &crate::theme::display(),
        2.0,
        mtm,
    );
    let body = wrapping(
        "Anything you see or send on this site, such as passwords or card numbers, could be \
         read or changed by others on the way. T-Shirt tried a secure connection first, and the \
         site did not answer it.",
        &ui::display_font(15.0, 0.0),
        &crate::theme::secondary(),
        5.0,
        mtm,
    );
    let back = text_button("Go Back", 15.0, true, mtm);
    ui::on_action(&back, |_| {
        defer(|app| {
            if let Some(window) = app.front_window() {
                window.leave_insecure(app, false);
            }
        })
    });
    let go_on = text_button(&format!("Continue to {host}"), 15.0, false, mtm);
    ui::on_action(&go_on, |_| {
        defer(|app| {
            if let Some(window) = app.front_window() {
                window.leave_insecure(app, true);
            }
        })
    });
    // The main choice is the safe one, on the right, as in the walkthrough.
    for subview in [&*mark as &NSView, &title, &body, &back, &go_on] {
        view.addSubview(subview);
    }
    view.set_layout(move |view| {
        let NSSize { width, height } = view.frame().size;
        let inner = WIDTH.min(width - 64.0);
        let left = ((width - inner) / 2.0).max(32.0);
        let title_height = title.sizeThatFits(NSSize::new(inner, 1000.0)).height;
        let body_height = body.sizeThatFits(NSSize::new(inner, 1000.0)).height;
        let total = 22.0 + title_height + 20.0 + body_height + 36.0 + 24.0;
        let mut top = ((height - total) / 2.0).max(32.0);
        mark.setFrame(rect(left, top, inner, 18.0));
        top += 22.0;
        title.setFrame(rect(left, top, inner, title_height));
        top += title_height + 20.0;
        body.setFrame(rect(left, top, inner, body_height));
        top += body_height + 36.0;
        go_on.sizeToFit();
        let go_on_width = go_on.frame().size.width;
        go_on.setFrame(rect(left, top, go_on_width.min(inner - 120.0), 24.0));
        back.setFrame(rect(left + inner - 120.0, top, 120.0, 24.0));
    });
}
