#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Builds T-Shirt.app, which contains everything that it needs.
# Usage: [T_SHIRT_BUILD=<build number>] ports/tee/mac/package.sh [folder for the app, target/release by default]

set -o errexit
set -o nounset
set -o pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
readonly destination="${1:-target/release}"
readonly app="${destination}/T-Shirt.app"
readonly bundle="ports/tee/mac/bundle"

# Homebrew's cargo ignores the version of Rust that Servo asks for.
if [[ -x "${HOME}/.cargo/bin/cargo" ]]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi
# Audio and video need the official GStreamer 1.28 for macOS, from gstreamer.freedesktop.org.
readonly gstreamer="/Library/Frameworks/GStreamer.framework/Versions/1.0"
if [[ ! -x "${gstreamer}/bin/pkg-config" ]]; then
    echo "GStreamer is not installed. See ports/tee/README.md." >&2
    exit 1
fi
export PATH="${gstreamer}/bin:${PATH}"
cargo build --release --package t-shirt

rm -rf "${app}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp "${bundle}/Info.plist" "${app}/Contents/Info.plist"
# Releases count up from 1 and update themselves; build 0, a build of your own, never does.
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${T_SHIRT_BUILD:-0}" "${app}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Add :TShirtReleaseDate string $(date -u +%Y-%m-%d)" "${app}/Contents/Info.plist"
cp "${bundle}/T-Shirt.icns" "${app}/Contents/Resources/T-Shirt.icns"
cp LICENSE "${app}/Contents/Resources/LICENSE"
# ABC Areal Mono, by Dinamo, is licensed to come with the app but must not be in this repository,
# so it is copied from the Mac that builds it. Without it the app uses the system font.
readonly fonts="${T_SHIRT_FONTS:-${HOME}/Library/Fonts}"
if compgen -G "${fonts}/ABCArealMono-*.ttf" > /dev/null; then
    mkdir -p "${app}/Contents/Resources/Fonts"
    cp "${fonts}"/ABCArealMono-*.ttf "${app}/Contents/Resources/Fonts/"
else
    echo "ABC Areal Mono is not in ${fonts}: the app will use the system font." >&2
fi
strip -x -o "${app}/Contents/MacOS/t-shirt" target/release/t-shirt

ports/tee/mac/bundle_gstreamer.py "${app}"
# GStreamer's MSE library deadlocks on pages with separate audio and video, such as YouTube: the app
# gets a copy with the fix.
ports/tee/mac/build_gstmse.sh "${app}/Contents/MacOS/lib/libgstmse-1.0.0.dylib"

# The app must not depend on anything that is only installed on this Mac.
for binary in "${app}/Contents/MacOS/t-shirt" "${app}/Contents/MacOS/lib/"*.dylib; do
    if otool -L "${binary}" | tail -n +2 |
        grep -v -E '^\s+(/usr/lib/|/System/Library/|@rpath/)'; then
        echo "${binary} needs the libraries above, which are not part of macOS." >&2
        exit 1
    fi
done
if otool -l "${app}/Contents/MacOS/t-shirt" "${app}/Contents/MacOS/lib/"*.dylib |
    grep -E '^\s+path /' | grep -v -E 'path /(usr/lib|System/Library)/'; then
    echo "The app searches the folders above for libraries." >&2
    exit 1
fi

# This signature is enough for this Mac. Giving the app to others needs a developer account.
codesign --force --sign - "${app}/Contents/MacOS/lib/"*.dylib
codesign --force --sign - "${app}"
codesign --verify --strict "${app}"
echo "Created ${app} ($(du -sh "${app}" | cut -f1 | tr -d ' '))"
