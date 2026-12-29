#!/usr/bin/env python3

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Writes the licenses of everything that T-Shirt is made of, which most of them ask for.

Usage: mac/notices.py FILE
"""

import json
import pathlib
import re
import subprocess
import sys

START = """T-Shirt is open source under the Mozilla Public License 2.0. Its code is at
https://github.com/dpermuy/t-shirt.

It is made with the work of others, listed below with their licenses.

- The fonts ABC Areal Mono and ABC Areal Semi Mono are by Dinamo Typefaces GmbH
  (https://abcdinamo.com), all rights reserved. They come with this app and may not be taken out
  of it.
- The words in suggested passwords are the EFF's long list for passphrases, by the Electronic
  Frontier Foundation (https://www.eff.org/dice), changed, under CC BY 3.0 US
  (https://creativecommons.org/licenses/by/3.0/us/).
- The ad blocker downloads EasyList and EasyPrivacy, by The EasyList authors
  (https://easylist.to), under GPL-3.0-or-later or CC BY-SA 3.0 or later.
- The app contains the standard library of Rust, by The Rust Project Contributors
  (https://www.rust-lang.org), under the MIT license or the Apache License 2.0.
"""

MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def used():
    """The packages that end up in the app, without those that only build or test it."""
    command = ["cargo", "metadata", "--format-version", "1", "--locked",
               "--filter-platform", "aarch64-apple-darwin"]
    data = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
    packages = {package["id"]: package for package in data["packages"]}
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    pending = [key for key, package in packages.items() if package["name"] == "t-shirt"]
    seen = set()
    while pending:
        key = pending.pop()
        if key in seen:
            continue
        seen.add(key)
        pending += [dependency["pkg"] for dependency in nodes[key]["deps"]
                    if any(kind["kind"] is None for kind in dependency["dep_kinds"])]
    return sorted((packages[key] for key in seen if packages[key]["source"]),
                  key=lambda package: (package["name"], package["version"]))


def texts(package):
    """The license and notices that come with a package. If it can be used under MIT, that one."""
    folder = pathlib.Path(package["manifest_path"]).parent
    files = [file for file in sorted(folder.iterdir()) if file.is_file() and
             re.match(r"(un)?licen[sc]e|copying|copyright|notice", file.name, re.I)]
    if any("mit" in file.name.lower() for file in files):
        files = [file for file in files if not re.search("apache|zlib|bsd|unlicen", file.name, re.I)]
    return [file.read_text(errors="replace").strip() for file in files]


def main():
    groups, without = {}, []
    packages = used()
    for package in packages:
        found = texts(package)
        for text in found:
            groups.setdefault(re.sub(r"\s+", " ", text), (text, []))[1].append(package)
        if not found:
            without.append(package)

    def line(package):
        where = package["repository"] or f"https://crates.io/crates/{package['name']}"
        return f"{package['name']} {package['version']}, {package['license']}, {where}"

    parts = [START, *("\n".join([*map(line, users), "", text]) for text, users in groups.values())]
    if without:
        by = [f"{line(package)}, by {', '.join(package['authors']) or 'its contributors'}"
              for package in without]
        parts.append("\n".join(["These come without a copy of their license:", *by]))
        if any("MIT" in package["license"] for package in without):
            parts.append("The MIT license, for those above that can be used under it:\n\n" + MIT)
    if any(package["license"] == "Apache-2.0" for package in without):
        # Its text is the same everywhere, so another package's copy will do.
        copies = (file for package in packages
                  for file in pathlib.Path(package["manifest_path"]).parent.glob("LICENSE*")
                  if "APACHE" in file.name.upper())
        text = next(file.read_text() for file in copies if "END OF TERMS" in file.read_text())
        parts.append("The Apache License 2.0, for those above that are under it:\n\n" + text.strip())
    pathlib.Path(sys.argv[1]).write_text(("\n\n" + "-" * 80 + "\n\n").join(parts) + "\n")
    print(f"{len(packages)} packages, {len(without)} without a license file: "
          f"{', '.join(sorted({package['license'] for package in without}))}")


main()
