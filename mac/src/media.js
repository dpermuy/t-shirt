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
    let sent = "none";
    const audible = (media) => !media.paused && !media.ended && !media.muted && media.volume > 0;
    const report = (event) => {
        const target = event.target;
        if (!(target instanceof HTMLMediaElement)) {
            return;
        }
        if (event.type === "pause" && !target.ended) {
            last = target;
        }
        const media = [...document.querySelectorAll("video, audio")];
        let state = "none";
        if (media.some(audible) || audible(target)) {
            state = "playing";
        } else if (last && last.paused && !last.ended && last.currentTime > 0) {
            state = "paused";
        }
        // Frames without media say nothing, so that they do not speak over those that have some.
        if (state !== sent) {
            sent = state;
            window.webkit.messageHandlers.teeMedia.postMessage(state);
        }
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
