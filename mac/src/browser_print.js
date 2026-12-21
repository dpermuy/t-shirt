// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Lets secure pages reach Zebra's Browser Print, the app that prints labels for sites. It answers
// on this Mac at http://localhost:9100 and https://localhost:9101. Sites that call the first from
// a secure page work in Chrome, which lets secure pages load plain http from this Mac, but WebKit
// stops such requests before they are sent. They are sent to the second instead, whose
// certificate T-Shirt trusts as it comes from this Mac (see `engine.rs`).
//
// It runs in the page's own world, in every frame, as it changes what the page's `fetch` and
// `XMLHttpRequest` do.
(() => {
    if (location.protocol !== "https:" || window.__teeBrowserPrint) {
        return;
    }
    window.__teeBrowserPrint = true;

    // The secure address for a plain one of Browser Print, or nothing for any other address.
    const secure = (address) => {
        let url;
        try {
            url = new URL(String(address), location.href);
        } catch {
            return null;
        }
        const isThisMac = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
        if (url.protocol !== "http:" || !isThisMac || url.port !== "9100") {
            return null;
        }
        url.protocol = "https:";
        url.port = "9101";
        return url.href;
    };

    const fetch = window.fetch;
    window.fetch = function (resource, options) {
        if (resource instanceof Request) {
            const address = secure(resource.url);
            if (address) {
                return fetch.call(this, new Request(address, resource), options);
            }
        } else {
            const address = secure(resource);
            if (address) {
                return fetch.call(this, address, options);
            }
        }
        return fetch.call(this, resource, options);
    };

    const open = XMLHttpRequest.prototype.open;
    XMLHttpRequest.prototype.open = function (method, address, ...rest) {
        return open.call(this, method, secure(address) || address, ...rest);
    };
})();
