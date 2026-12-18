#!/usr/bin/env python3

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Copies the GStreamer plugins that Servo loads, and every library they need, into T-Shirt.app.

Usage: bundle_gstreamer.py <path to T-Shirt.app>

The files go to Contents/MacOS/lib with their names unchanged, because Servo loads the plugins
from there by name. Everything refers to them through @rpath, so the app does not need
GStreamer.framework on the Mac it runs on.
"""

import ast
import os
import platform
import shutil
import subprocess
import sys

GSTREAMER = "/Library/Frameworks/GStreamer.framework/Versions/1.0/lib"
SEARCH_PATHS = [GSTREAMER, os.path.join(GSTREAMER, "gstreamer-1.0")]
PLUGIN_LISTS = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "components", "servo", "gstreamer_plugin_lists"
)


def plugin_names() -> list[str]:
    """The plugins in the lists that Servo compiles in, which are Rust arrays and Python lists at once."""
    names = []
    for list_name in ["common.rs.in", "macos.rs.in"]:
        with open(os.path.join(PLUGIN_LISTS, list_name)) as file:
            lines = [line for line in file.read().splitlines() if not line.strip().startswith("//")]
        names.extend(ast.literal_eval("\n".join(lines)))
    return [f"lib{name}.dylib" for name in names]


def is_system(reference: str) -> bool:
    return reference.startswith("/usr/lib/") or reference.startswith("/System/Library/")


def references(binary: str) -> list[str]:
    """The libraries that a binary refers to, without its own name and the system's libraries."""
    output = subprocess.check_output(["otool", "-L", binary], text=True)
    own_name = subprocess.check_output(["otool", "-D", binary], text=True).splitlines()[1:]
    found = []
    for line in output.splitlines():
        if not line.startswith("\t"):
            continue
        reference = line.strip().rsplit(" (", 1)[0]
        if not is_system(reference) and reference not in own_name and reference not in found:
            found.append(reference)
    return found


def resolve(reference: str) -> str:
    """The file in GStreamer.framework that a reference is about."""
    name = os.path.basename(reference)
    if reference.startswith("@rpath/") or reference.startswith(GSTREAMER):
        for directory in SEARCH_PATHS:
            candidate = os.path.join(directory, name)
            if os.path.exists(candidate):
                return candidate
    sys.exit(f"Cannot find {reference}, which is not part of GStreamer.framework or macOS.")


def run(*arguments: str) -> None:
    subprocess.run(arguments, check=True, stderr=subprocess.DEVNULL)


def make_relative(binary: str, rpath: str) -> None:
    """Make a binary find GStreamer's libraries through `rpath` instead of the framework."""
    for reference in references(binary):
        if not reference.startswith("@rpath/"):
            run("install_name_tool", "-change", reference, "@rpath/" + os.path.basename(reference), binary)
    existing = subprocess.check_output(["otool", "-l", binary], text=True)
    if f"path {rpath} " not in existing:
        run("install_name_tool", "-add_rpath", rpath, binary)


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    executable = os.path.join(sys.argv[1], "Contents", "MacOS", "t-shirt")
    destination = os.path.join(sys.argv[1], "Contents", "MacOS", "lib")
    if not os.path.isdir(GSTREAMER):
        sys.exit(f"GStreamer is not installed at {GSTREAMER}.")
    shutil.rmtree(destination, ignore_errors=True)
    os.makedirs(destination)

    pending = [os.path.join(GSTREAMER, "gstreamer-1.0", name) for name in plugin_names()]
    pending += [resolve(reference) for reference in references(executable)]
    copied = set()
    while pending:
        source = pending.pop()
        name = os.path.basename(source)
        if name in copied:
            continue
        if not os.path.exists(source):
            sys.exit(f"Servo needs {source}, which is missing.")
        copied.add(name)
        target = os.path.join(destination, name)
        # Only the processor of this Mac is kept: GStreamer's libraries contain two.
        architectures = subprocess.check_output(["lipo", "-archs", source], text=True).split()
        if len(architectures) > 1:
            run("lipo", source, "-thin", platform.machine(), "-output", target)
        else:
            shutil.copyfile(source, target)
        os.chmod(target, 0o755)
        run("install_name_tool", "-id", "@rpath/" + name, target)
        make_relative(target, "@loader_path")
        pending += [resolve(reference) for reference in references(source)]

    make_relative(executable, "@executable_path/lib")
    print(f"Copied {len(copied)} GStreamer libraries into the app.")


if __name__ == "__main__":
    main()
