#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Builds T-Shirt.app, which contains everything that it needs.
# Usage: [T_SHIRT_BUILD=<build number>] mac/package.sh [folder for the app, target/release by default]

set -o errexit
set -o nounset
set -o pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
readonly destination="${1:-target/release}"
readonly app="${destination}/T-Shirt.app"
readonly bundle="mac/bundle"

# Homebrew's cargo ignores the version of Rust that the repository asks for.
if [[ -x "${HOME}/.cargo/bin/cargo" ]]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi
cargo build --release --package t-shirt

rm -rf "${app}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp "${bundle}/Info.plist" "${app}/Contents/Info.plist"
# The version is the workspace's, in Cargo.toml, such as 1.0.0.
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${version}" "${app}/Contents/Info.plist"
# Releases count up from 1 and update themselves; build 0, a build of your own, never does.
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${T_SHIRT_BUILD:-0}" "${app}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Add :TShirtReleaseDate string $(date -u +%Y-%m-%d)" "${app}/Contents/Info.plist"
cp "${bundle}/T-Shirt.icns" "${app}/Contents/Resources/T-Shirt.icns"
cp LICENSE "${app}/Contents/Resources/LICENSE"
# The licenses of everything the app is made of. The About window opens them.
mac/notices.py "${app}/Contents/Resources/Acknowledgements.txt"
# ABC Areal Mono and Semi Mono, by Dinamo, are licensed to come with the app but must not be in
# this repository, so they are copied from the Mac that builds it. Without them the app uses the
# system font.
readonly fonts="${T_SHIRT_FONTS:-${HOME}/Library/Fonts}"
for family in ABCArealMono ABCArealSemiMono; do
    if compgen -G "${fonts}/${family}-*.ttf" > /dev/null; then
        mkdir -p "${app}/Contents/Resources/Fonts"
        cp "${fonts}/${family}"-*.ttf "${app}/Contents/Resources/Fonts/"
    else
        echo "${family} is not in ${fonts}: the app will use the system font." >&2
    fi
done
strip -x -o "${app}/Contents/MacOS/t-shirt" target/release/t-shirt

# The app must not depend on anything that is only installed on this Mac: pages are shown by the
# WebKit that comes with macOS.
binary="${app}/Contents/MacOS/t-shirt"
if otool -L "${binary}" | tail -n +2 | grep -v -E '^\s+(/usr/lib/|/System/Library/)'; then
    echo "${binary} needs the libraries above, which are not part of macOS." >&2
    exit 1
fi

# Releases are signed with the same certificate every time, so that macOS knows each update as
# the same app and keeps what it was allowed, such as Full Disk Access. The certificate is made on
# the Mac that builds releases and kept in a keychain of its own; see README.md. Without it, the
# app gets a signature that is only enough for this Mac, and that macOS takes for a new app with
# every build. Giving the app to others needs a developer account.
readonly signing="${T_SHIRT_SIGNING:-${HOME}/.t-shirt-signing}"
if [ -f "${signing}/signing.keychain-db" ]; then
    keychain="${signing}/signing.keychain-db"
    security unlock-keychain -p "$(cat "${signing}/password")" "${keychain}"
    identity=$(openssl x509 -in "${signing}/cert.pem" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g')
    codesign --force --keychain "${keychain}" --sign "${identity}" "${app}"
    security lock-keychain "${keychain}"
elif [ -n "${T_SHIRT_REQUIRE_SIGNING:-}" ]; then
    echo "There is no signing certificate in ${signing}, and releases need one." >&2
    exit 1
else
    codesign --force --sign - "${app}"
fi
codesign --verify --strict "${app}"
echo "Created ${app} ($(du -sh "${app}" | cut -f1 | tr -d ' '))"
