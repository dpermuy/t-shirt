// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Lets the player in T-Shirt's sidebar go to the previous or next track, and show how loud
// what plays is. It runs in the page's own world, where pages tell Media Session what their
// previous and next buttons do, and where their media can be listened to.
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

    // The analyser of the one element that is listened to. An element can only be listened to
    // once, and only media of the page's own origin, or shared with it, can be: anything else
    // would go silent. So would media heard through a context that is not running, and media
    // streamed through Media Source, as YouTube's is, which WebKit cannot listen to.
    let listened = null;
    let analyser = null;
    let data = null;
    // WebKit lets a context run only when it is made as the user does something, so it is made
    // then, on pages that have media, and kept for when the player asks.
    let context = null;
    const prepare = () => {
        if (context || !document.querySelector("video, audio")) {
            return;
        }
        const Context = window.AudioContext || window.webkitAudioContext;
        if (!Context) {
            return;
        }
        // It starts out suspended and runs a moment later; until it does, nothing listens.
        context = new Context();
        context.resume().catch(() => {});
    };
    for (const type of ["pointerdown", "keydown"]) {
        addEventListener(type, prepare, { capture: true, passive: true });
    }
    const canListen = (media) => {
        try {
            const url = new URL(media.currentSrc, location.href);
            if (url.protocol === "blob:" || media.srcObject) {
                return false;
            }
            return url.origin === location.origin || media.crossOrigin !== null;
        } catch (error) {
            return false;
        }
    };
    hidden("__teeLevels", () => {
        const media = [...document.querySelectorAll("video, audio")]
            .find((media) => !media.paused && !media.muted && media.volume > 0);
        if (!media) {
            return "";
        }
        if (media !== listened) {
            if (listened || !canListen(media)) {
                return "";
            }
            if (!context || context.state !== "running") {
                return "";
            }
            const source = context.createMediaElementSource(media);
            analyser = context.createAnalyser();
            analyser.fftSize = 64;
            analyser.smoothingTimeConstant = 0.75;
            source.connect(analyser);
            analyser.connect(context.destination);
            data = new Uint8Array(analyser.frequencyBinCount);
            listened = media;
        }
        analyser.getByteFrequencyData(data);
        const levels = [];
        for (let band = 0; band < 16; band++) {
            levels.push((data[band + 1] / 255).toFixed(2));
        }
        return levels.join(",");
    });
})();
