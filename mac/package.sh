#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Builds T-Shirt.app, which contains everything that it needs.
# Usage: ports/tee/mac/package.sh [folder for the app, target/release by default]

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
cargo build --release --package t-shirt

rm -rf "${app}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp "${bundle}/Info.plist" "${app}/Contents/Info.plist"
cp "${bundle}/T-Shirt.icns" "${app}/Contents/Resources/T-Shirt.icns"
cp LICENSE "${app}/Contents/Resources/LICENSE"
strip -x -o "${app}/Contents/MacOS/t-shirt" target/release/t-shirt

# The app must not depend on anything that is only installed on this Mac.
if otool -L "${app}/Contents/MacOS/t-shirt" | tail -n +2 |
    grep -v -E '^\s+(/usr/lib/|/System/Library/)'; then
    echo "The libraries above are not part of macOS." >&2
    exit 1
fi

# This signature is enough for this Mac. Giving the app to others needs a developer account.
codesign --force --sign - "${app}"
codesign --verify --strict "${app}"
echo "Created ${app} ($(du -sh "${app}" | cut -f1 | tr -d ' '))"
