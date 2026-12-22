// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Tells T-Shirt whether a page plays something that can be heard, or paused it, for the button
// in its row. It runs in every frame, in WebKit's world for the app's own scripts.
(() => {
    if (window.__teeMedia) {
        return;
    }
    window.__teeMedia = true;
    let last = null;
    let sent = "";
    let watch = null;
    const audible = (media) => !media.paused && !media.ended && !media.muted && media.volume > 0;
    // What plays, as Media Session names it, else as the page does, and whether the page's
    // previous and next buttons can be pressed, which its own world notes on the document.
    const describe = (state) => {
        const metadata = navigator.mediaSession?.metadata;
        const actions = (document.documentElement?.getAttribute("data-tee-actions") || "").split(" ");
        // Without handlers, previous starts what plays again, and next presses the page's own
        // next button, if it shows one.
        const nextControl = [...document.querySelectorAll(".ytp-next-button, [aria-label^='Next' i], [title^='Next' i]")]
            .some((control) => !control.disabled && control.getAttribute("aria-disabled") !== "true" &&
                (getComputedStyle(control).display !== "none" || control.href));
        return JSON.stringify({
            state,
            title: metadata?.title || document.title || "",
            artist: metadata?.artist || "",
            previous: actions.includes("previoustrack") || state !== "none",
            next: actions.includes("nexttrack") || nextControl,
        });
    };
    const send = (target) => {
        const media = [...document.querySelectorAll("video, audio")];
        let state = "none";
        if (media.some(audible) || (target && audible(target))) {
            state = "playing";
        } else if (last && last.paused && !last.ended && last.currentTime > 0) {
            state = "paused";
        }
        const message = describe(state);
        // Frames without media say nothing, so that they do not speak over those that have some.
        if (message !== sent && (state !== "none" || sent !== "")) {
            sent = message;
            window.webkit.messageHandlers.teeMedia.postMessage(message);
        }
        // Titles change while something plays, as when a video ends and the next begins.
        if (state === "playing" && !watch) {
            watch = setInterval(() => send(null), 2000);
        } else if (state !== "playing" && watch) {
            clearInterval(watch);
            watch = null;
        }
    };
    const report = (event) => {
        const target = event.target;
        if (!(target instanceof HTMLMediaElement)) {
            return;
        }
        if (event.type === "pause" && !target.ended) {
            last = target;
        }
        send(target);
    };
    for (const type of ["play", "playing", "pause", "ended", "emptied", "volumechange"]) {
        document.addEventListener(type, report, true);
    }
    window.__teeResume = () => {
        if (last) {
            last.play().catch(() => {});
        }
    };
})();
