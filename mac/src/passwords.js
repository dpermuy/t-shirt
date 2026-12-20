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
    const report = (scope) => {
        const passwords = [...(scope || document).querySelectorAll("input[type=password]")].filter(
            (field) => field.value,
        );
        // On a form to sign up, the new password is the one to keep.
        const password =
            passwords.find((field) => autocomplete(field) === "new-password") || passwords[0];
        if (!password) {
            return;
        }
        const username = usernameFor(password);
        const details = JSON.stringify({ username: username ? username.value : "", password: password.value });
        if (details !== last) {
            last = details;
            window.webkit.messageHandlers.teeLogins.postMessage(MARK + details);
        }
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
    document.addEventListener(
        "keydown",
        (event) => {
            if (event.key === "Enter" && event.target instanceof HTMLInputElement) {
                report(event.target.form || document);
            }
        },
        true,
    );

    // Fill in a saved login, also when the form shows up later. T-Shirt calls this for the
    // page's own site only.
    window.__teeFillLogin = (login) => {
        const set = (field, value) => {
            const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
            setter.call(field, value);
            field.dispatchEvent(new Event("input", { bubbles: true }));
            field.dispatchEvent(new Event("change", { bubbles: true }));
        };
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
            if (username && !username.value && login.username) {
                set(username, login.username);
            }
            if (password && !password.value) {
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
