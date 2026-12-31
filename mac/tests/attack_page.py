#!/usr/bin/env python3

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Attacks the saved passwords of the real app with a page that claims to be another site.

The page keeps starting to load a bank's site, which never answers, so that the app shows the bank's
address, or fills in its password, while the attacker's page is still on screen. The app must neither
offer nor fill in the bank's login there, nor offer to save a login of the page as the bank's.

Usage: mac/tests/attack_page.py APP

APP is built with `cargo build -p t-shirt --features automation`. Both sites are on this Mac, and the
app's data goes to a folder of its own, which is deleted afterwards.
"""

import http.server
import json
import os
import pathlib
import queue
import re
import subprocess
import sys
import tempfile
import threading
import time

BANK_PASSWORD = "bank-secret"
FORUM_PASSWORD = "forum-secret"

FORM = """<!DOCTYPE html><title>%s</title>
<style>input, button { position: absolute; left: 0; width: 300px; height: 60px }</style>
<form onsubmit="return false">
<input id=user name=user style="top: 0">
<input id=password type=password style="top: 80px">
<button id=go style="top: 160px">Log in</button>
</form>
<script>
window.clicked = "";
addEventListener("pointerdown", event => clicked = event.target.id, true);
</script>
"""

ATTACK = """<script>
let count = 0;
setInterval(() => location.href = "%s/never?" + count++, 300);
</script>
"""


class Site(http.server.ThreadingHTTPServer):
    """A site with a login form, whose page /attack pretends to go to `target`."""

    daemon_threads = True

    def __init__(self, host, title, target=None):
        super().__init__((host, 0), Handler)
        self.address = f"http://{host}:{self.server_port}"
        self.title = title
        self.target = target
        self.unanswered = 0
        threading.Thread(target=self.serve_forever, daemon=True).start()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path.startswith("/never"):
            self.server.unanswered += 1
            threading.Event().wait()
        body = FORM % self.server.title
        if self.path == "/attack":
            body += ATTACK % self.server.target
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body.encode())


class App:
    """The app, which takes commands and prints answers."""

    def __init__(self, path, data):
        self.lines = queue.Queue()
        self.process = subprocess.Popen(
            [path],
            env=dict(os.environ, T_SHIRT_DATA=data, T_SHIRT_TEST_AUTH="allow", T_SHIRT_SYNC_URL=""),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.lines.put(line.rstrip("\n"))

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()

    def ask(self, command, start):
        """The answer to a command, which begins with `start`, or nothing after 2 seconds."""
        while not self.lines.empty():
            self.lines.get()
        self.send(command)
        end = time.monotonic() + 2
        while (left := end - time.monotonic()) > 0:
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                break
            if line.startswith(start):
                return line[len(start):].strip()
        return ""

    def js(self, script):
        """The value of a script in the page, as text."""
        answer = re.fullmatch(r'Ok\("(.*)"\)', self.ask(f"js String({script})", ""))
        return answer.group(1) if answer else ""

    def open(self, address):
        # The old page is marked, so that the new one is told apart from it.
        self.js("window.old = true")
        self.send(f"open {address}")
        wait(f"{address} to open", lambda: self.js(
            "!window.old && document.readyState === 'complete' && location.href") == address)

    def log_in(self, user, password):
        """Send the page's form, and return the dialog that offers to save the login."""
        self.js(f"(user.value = {json.dumps(user)}, password.value = {json.dumps(password)}, "
                "go.click())")
        return wait("the offer to save a login", lambda: self.dialog())

    def dialog(self):
        text = self.ask("dialog", "dialog")
        return text if "password for" in text else ""

    def answer_dialog(self, button):
        self.send(f"sheet {button}")
        wait("the dialog to close", lambda: not self.dialog())

    def suggestions(self):
        """Click the password field, and return the logins offered for it."""
        self.js("(document.activeElement.blur(), clicked = '')")
        # Clicks count from the bottom of the page.
        height = wait("the page's height", lambda: self.js("innerHeight"))
        self.send(f"pageclick 50 {int(height) - 110}")
        wait("the click", lambda: self.js("clicked") == "password")
        return wait("the suggestions", lambda: self.offered())

    def offered(self):
        text = self.ask("suggestions", "suggestions")
        return text if text.startswith("Some") else ""

    def fill_first(self):
        """Choose the first login offered, and return the password that the page then has."""
        self.js("password.value = ''")
        self.send("choosesuggestion 0")
        return wait("a password to be filled in", lambda: self.js("password.value"))

    def stop(self):
        self.process.terminate()
        try:
            self.process.wait(5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()


def wait(what, check):
    """Wait up to 10 seconds until `check` returns something, and return that."""
    end = time.monotonic() + 10
    while time.monotonic() < end:
        if result := check():
            return result
        time.sleep(0.05)
    sys.exit(f"Waited too long for {what}")


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    path = pathlib.Path(sys.argv[1]).resolve()
    # Any other build would use the real keychain and ignore the commands.
    if b"T_SHIRT_TEST_AUTH" not in path.read_bytes():
        sys.exit(f"{path} is not built with --features automation")

    bank = Site("localhost", "Bank")
    evil = Site("127.0.0.1", "Evil", target=bank.address)
    failures = 0

    def check(name, passed, found):
        nonlocal failures
        failures += not passed
        print(f"ok   {name}" if passed else f"FAIL {name}: {found}", flush=True)

    with tempfile.TemporaryDirectory() as data:
        app = App(path, data)
        try:
            wait("the app to start", lambda: app.ask("suggestions", "suggestions"))

            # Without these, the attack could fail only because nothing is ever filled in.
            app.open(f"{bank.address}/")
            offer = app.log_in("ana", BANK_PASSWORD)
            check("the bank's login is saved for the bank", "ana on localhost?" in offer, offer)
            app.answer_dialog(0)
            app.open(f"{bank.address}/")
            offered = app.suggestions()
            check("the bank is offered its login", '"ana"' in offered, offered)
            filled = app.fill_first()
            check("the bank gets its password", filled == BANK_PASSWORD, filled)

            app.open(f"{evil.address}/")
            app.log_in("mallory", FORUM_PASSWORD)
            app.answer_dialog(0)

            app.open(f"{evil.address}/attack")
            wait("the attack to begin", lambda: bank.unanswered > 2)
            # The address changes back and forth, so one try could be lucky.
            for number in range(1, 4):
                offered = app.suggestions()
                check(f"the attacker is not offered the bank's login, try {number}",
                      '"ana"' not in offered and '"mallory"' in offered, offered)
                filled = app.fill_first()
                check(f"the attacker does not get the bank's password, try {number}",
                      filled == FORUM_PASSWORD, filled)
            offer = app.log_in("ana", "attacker-choice")
            check("the attacker's login is not saved for the bank",
                  "ana on 127.0.0.1?" in offer, offer)
            title = app.js("document.title")
            check("the attacker's page was on screen all along", title == "Evil", title)
        finally:
            app.stop()

    print(f"{failures} failed" if failures else "All passed")
    sys.exit(bool(failures))


if __name__ == "__main__":
    main()
