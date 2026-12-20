/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The zoom of each site, which pages of the site open with again.

use std::collections::BTreeMap;

use crate::app::App;
use crate::engine::WebView;

const KEY: &str = "site_zoom";

fn host_of(webview: &WebView) -> Option<String> {
    let host = webview.url()?.host_str()?.to_ascii_lowercase();
    Some(host.strip_prefix("www.").unwrap_or(&host).to_owned())
}

fn zooms(app: &App) -> BTreeMap<String, f32> {
    app.with_store(|store| store.value::<BTreeMap<String, f32>>(KEY))
        .unwrap_or_default()
}

/// Keep the zoom of the page's site. Back at actual size, there is nothing to keep.
pub fn remember(app: &App, webview: &WebView) {
    let Some(host) = host_of(webview) else {
        return;
    };
    let zoom = webview.page_zoom();
    let mut zooms = zooms(app);
    match (zoom - 1.0).abs() < 0.01 {
        true => zooms.remove(&host),
        false => zooms.insert(host, zoom),
    };
    app.with_store(|store| store.set_value(KEY, &zooms));
}

/// Give the page the zoom of its site.
pub fn apply(app: &App, webview: &WebView) {
    let Some(host) = host_of(webview) else {
        return;
    };
    let zoom = zooms(app).get(&host).copied().unwrap_or(1.0);
    if (webview.page_zoom() - zoom).abs() > 0.001 {
        webview.set_page_zoom(zoom);
        crate::run_loop::wake();
    }
}
