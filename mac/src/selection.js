// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Tells T-Shirt which text somebody selected, so that it can copy it. It runs in WebKit's world
// for the app's own scripts, where pages cannot see it. Only what the mouse or the keyboard
// selected counts, not what the page selects itself. Text in boxes that are typed into is left
// alone, so that pasting over it still pastes what was copied before.
(() => {
    if (window.__teeSelection) {
        return;
    }
    window.__teeSelection = true;
    let last = "";
    let isPressed = false;
    let lastUsed = 0;
    let timer = 0;

    const isTypedInto = (node) => {
        const element = node?.nodeType === Node.ELEMENT_NODE ? node : node?.parentElement;
        return Boolean(element?.isContentEditable || element?.closest("input, textarea"));
    };
    const report = () => {
        const selection = window.getSelection();
        const text = selection?.isCollapsed === false ? selection.toString() : "";
        if (!text.trim()) {
            last = "";
            return;
        }
        if (
            text === last ||
            isTypedInto(selection.anchorNode) ||
            isTypedInto(selection.focusNode) ||
            isTypedInto(document.activeElement)
        ) {
            return;
        }
        last = text;
        window.webkit.messageHandlers.teeSelection.postMessage(text);
    };
    // Selecting goes on for a while, by dragging or with ⇧ and the arrow keys.
    const wait = () => {
        clearTimeout(timer);
        if (!isPressed && Date.now() - lastUsed < 1000) {
            timer = setTimeout(report, 250);
        }
    };
    const listen = (name, action) =>
        window.addEventListener(
            name,
            (event) => {
                if (event.isTrusted) {
                    lastUsed = Date.now();
                    action();
                }
            },
            { capture: true, passive: true },
        );
    listen("mousedown", () => {
        isPressed = true;
        clearTimeout(timer);
    });
    listen("mouseup", () => {
        isPressed = false;
        wait();
    });
    listen("keydown", () => {});
    document.addEventListener("selectionchange", wait);
})();
