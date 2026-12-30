// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Tells T-Shirt when somebody logs in on a page, so that it can offer to save the password, by
// sending it a marked message. It runs in WebKit's world for the app's own scripts, where pages
// cannot see it or send T-Shirt messages. Only the page itself reports, not frames in it.
(() => {
    if (window.top !== window || window.__teeLogins) {
        return;
    }
    window.__teeLogins = true;
    // Servo does not have the autocomplete property yet.
    const autocomplete = (field) => (field.getAttribute("autocomplete") || "").toLowerCase();
    const MARK = "\u0001T-Shirt login ";

    // The field with the username for a password field: the last field before it that takes text.
    const usernameFor = (password) => {
        const scope = password.form || document;
        const fields = [...scope.querySelectorAll("input")];
        const before = fields.slice(0, fields.indexOf(password)).reverse();
        return before.find(
            (field) =>
                ["text", "email", "tel", ""].includes(field.type) &&
                field.value &&
                field.type !== "hidden",
        );
    };

    let last = "";
    // The login in a form, as T-Shirt reads it, or nothing when it has no password.
    const loginIn = (scope) => {
        const passwords = [...(scope || document).querySelectorAll("input[type=password]")].filter(
            (field) => field.value,
        );
        // On a form to sign up, the new password is the one to keep.
        const password =
            passwords.find((field) => autocomplete(field) === "new-password") || passwords[0];
        if (!password) {
            return null;
        }
        const username = usernameFor(password);
        return JSON.stringify({ username: username ? username.value : "", password: password.value });
    };
    const send = (details) => {
        if (details && details !== last) {
            last = details;
            window.webkit.messageHandlers.teeLogins.postMessage(MARK + details);
        }
    };
    // While Return is down, see below, reports wait for it to come up.
    let enterIsDown = false;
    let pending = null;
    const report = (scope) => {
        const details = loginIn(scope);
        if (enterIsDown) {
            pending = details || pending;
        } else {
            send(details);
        }
    };
    const sendPending = () => {
        enterIsDown = false;
        const details = pending;
        pending = null;
        send(details);
    };

    document.addEventListener("submit", (event) => report(event.target), true);
    document.addEventListener(
        "click",
        (event) => {
            const button = event.target.closest && event.target.closest("button, input[type=submit], [role=button]");
            if (button) {
                report(button.closest("form") || document);
            }
        },
        true,
    );
    // The login is read when Return goes down, before the page can empty the form, but only
    // reported when it comes up, also when Return submits the form with a click or a submit
    // event. WebKit hands a key that the page did not mark as handled back to the app, and if
    // T-Shirt asked to save the password before that, the Return would land on the question and
    // press its Save button.
    document.addEventListener(
        "keydown",
        (event) => {
            if (event.key === "Enter") {
                enterIsDown = true;
                if (event.target instanceof HTMLInputElement) {
                    report(event.target.form || document);
                }
            }
        },
        true,
    );
    document.addEventListener(
        "keyup",
        (event) => {
            if (event.key === "Enter") {
                sendPending();
            }
        },
        true,
    );
    // The page may go away, or lose the keyboard, before the key comes up.
    window.addEventListener("pagehide", sendPending, true);
    window.addEventListener("blur", sendPending);

    // T-Shirt has logins for this site: when somebody clicks a field of a login form, tell it
    // where the field is, so that it can suggest them below it. A login is only filled in once
    // one is chosen and its user proves they own the Mac.
    const FILL = "\u0001T-Shirt fill ";
    window.__teeOfferLogin = () => {
        if (window.__teeOffered) {
            return;
        }
        window.__teeOffered = true;
        const isLoginField = (field) =>
            field instanceof HTMLInputElement &&
            !field.disabled &&
            !field.readOnly &&
            (field.type === "password" ||
                field.type === "email" ||
                autocomplete(field).includes("username") ||
                /user|mail|login/i.test(field.name + " " + field.id)) &&
            autocomplete(field) !== "new-password";
        document.addEventListener(
            "pointerdown",
            (event) => {
                if (event.button !== 0 || !isLoginField(event.target)) {
                    return;
                }
                const place = event.target.getBoundingClientRect();
                window.webkit.messageHandlers.teeLogins.postMessage(
                    FILL +
                        JSON.stringify({
                            x: place.left,
                            y: place.top,
                            width: place.width,
                            height: place.height,
                        }),
                );
            },
            true,
        );
    };

    // Fill in a saved login, also when the form shows up later, over what was typed in. T-Shirt
    // calls this for the page's own site only, once somebody chose the login.
    window.__teeFillLogin = (login) => {
        // Another page may have taken the place of the one that T-Shirt meant.
        const isLocal = ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname);
        if (location.hostname !== login.host || !(location.protocol === "https:" || isLocal)) {
            return;
        }
        const set = (field, value) => {
            const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
            setter.call(field, value);
            field.dispatchEvent(new Event("input", { bubbles: true }));
            field.dispatchEvent(new Event("change", { bubbles: true }));
        };
        // The username only once, so that a form that changes does not undo a correction.
        let usernameIsFilled = false;
        const visible = (field) => field.offsetParent !== null || field.getClientRects().length > 0;
        const fill = () => {
            const password = [...document.querySelectorAll("input[type=password]")].find(
                (field) => visible(field) && autocomplete(field) !== "new-password",
            );
            const scope = (password && password.form) || document;
            const usernames = [...scope.querySelectorAll("input")].filter(
                (field) =>
                    visible(field) &&
                    (autocomplete(field).includes("username") ||
                        field.type === "email" ||
                        /user|mail|login/i.test(field.name + " " + field.id)),
            );
            const username = password ? usernames.filter((field) =>
                field.compareDocumentPosition(password) & Node.DOCUMENT_POSITION_FOLLOWING).pop() : usernames[0];
            if (username && login.username && !usernameIsFilled) {
                set(username, login.username);
                usernameIsFilled = true;
            }
            if (password) {
                set(password, login.password);
                return true;
            }
            return false;
        };
        if (fill()) {
            return;
        }
        // Some sites ask for the username first, and for the password on the next step.
        const observer = new MutationObserver(() => {
            if (fill()) {
                observer.disconnect();
            }
        });
        observer.observe(document.documentElement, { childList: true, subtree: true });
        setTimeout(() => observer.disconnect(), 60000);
    };
})();
