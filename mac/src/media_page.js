// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Lets the player in T-Shirt's sidebar go to the previous or next track. It runs in the page's
// own world, where pages tell Media Session what their previous and next buttons do.
(() => {
    if (window.__teeAction) {
        return;
    }
    const actions = new Map();
    // Pages set the handlers through the prototype, which some reach past what is set on
    // navigator.mediaSession itself, so the prototype's method is the one that is wrapped.
    const prototype = window.MediaSession?.prototype;
    const setActionHandler = prototype?.setActionHandler;
    if (setActionHandler) {
        prototype.setActionHandler = function (action, handler) {
            if (handler) {
                actions.set(action, handler);
            } else {
                actions.delete(action);
            }
            // The app's script, in a world of its own, reads which there are from here.
            document.documentElement?.setAttribute("data-tee-actions", [...actions.keys()].join(" "));
            return setActionHandler.call(this, action, handler);
        };
    }
    const hidden = (name, value) => Object.defineProperty(window, name, { value });
    // Pages without handlers still have a player: previous starts what plays again, and next
    // presses the page's own next button, as on YouTube.
    // Players hide their controls while the pointer is away, so a control counts unless it is
    // turned off or not there at all.
    // A hidden link still says where next is.
    const usable = (control) =>
        !control.disabled && control.getAttribute("aria-disabled") !== "true" &&
        (getComputedStyle(control).display !== "none" || control.href);
    const nextControl = () =>
        [...document.querySelectorAll(".ytp-next-button, [aria-label^='Next' i], [title^='Next' i]")]
            .find(usable);
    const playing = () =>
        [...document.querySelectorAll("video, audio")].find((media) => !media.ended && media.currentTime > 0);
    hidden("__teeAction", (action) => {
        const handler = actions.get(action);
        if (handler) {
            try {
                handler({ action });
            } catch (error) {}
            return true;
        }
        if (action === "previoustrack" && playing()) {
            playing().currentTime = 0;
            return true;
        }
        const next = action === "nexttrack" && nextControl();
        if (next) {
            if (getComputedStyle(next).display === "none" && next.href) {
                location.href = next.href;
            } else {
                next.click();
            }
            return true;
        }
        return false;
    });
})();
