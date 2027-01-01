#!/usr/bin/env python3

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Checks that the window has the theme's colors after the app was killed and started again, also
with transparency, where the sidebar once lost its color until the theme was set anew.

Usage: mac/tests/theme_restart.py APP

APP is built with `cargo build -p t-shirt --features automation`. Its data goes to a folder of its
own, which is deleted afterwards.
"""

import os
import pathlib
import struct
import subprocess
import sys
import tempfile
import time

# A place in the sidebar with nothing on it, from the top left.
SIDEBAR = (60, 500)


class App:
    def __init__(self, path, data):
        self.data = data
        self.process = subprocess.Popen(
            [path],
            env=dict(os.environ, T_SHIRT_DATA=data, T_SHIRT_SYNC_URL=""),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        # Every command waits for the one before it, and this one answers when the app runs.
        self.send("windowid")
        self.until("windowid")
        time.sleep(1)

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()

    def until(self, start):
        for line in self.process.stdout:
            if line.startswith(start):
                return line.strip()
        sys.exit("The app stopped")

    def color(self):
        """The color of the sidebar on the screen."""
        picture, plain = (os.path.join(self.data, name) for name in ("shot.png", "shot.bmp"))
        self.send(f"shot {picture}")
        if self.until("shot") != "shot true":
            sys.exit("Could not take a picture of the window")
        subprocess.run(["sips", "-s", "format", "bmp", picture, "--out", plain],
                       check=True, stdout=subprocess.DEVNULL)
        data = pathlib.Path(plain).read_bytes()
        start, = struct.unpack_from("<I", data, 10)
        width, height, _, bits = struct.unpack_from("<iiHH", data, 18)
        row = (width * bits // 8 + 3) // 4 * 4
        x, y = SIDEBAR
        y = height - 1 - y if height > 0 else y
        blue, green, red = data[start + y * row + x * bits // 8:][:3]
        return red, green, blue

    def kill(self):
        self.process.kill()
        self.process.wait()


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    path = pathlib.Path(sys.argv[1]).resolve()
    if b"T_SHIRT_TEST_AUTH" not in path.read_bytes():
        sys.exit(f"{path} is not built with --features automation")
    failures = 0
    for transparency in [0, 40]:
        with tempfile.TemporaryDirectory() as data:
            app = App(path, data)
            try:
                app.send("theme Academic")
                app.send(f"transparency {transparency}")
                time.sleep(1)
                before = app.color()
                app.kill()
                app = App(path, data)
                after = app.color()
            finally:
                app.kill()
        # What is behind the window may have changed a little.
        passed = all(abs(a - b) <= 8 for a, b in zip(before, after))
        failures += not passed
        print(f"{'ok  ' if passed else 'FAIL'} at {transparency}% transparency: {before}, then {after}")
    print(f"{failures} failed" if failures else "All passed")
    sys.exit(bool(failures))


if __name__ == "__main__":
    main()
