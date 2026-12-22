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
    hidden("__teeAction", (action) => {
        const handler = actions.get(action);
        if (!handler) {
            return false;
        }
        try {
            handler({ action });
        } catch (error) {}
        return true;
    });
})();
