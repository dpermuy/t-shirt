#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Makes the website's fonts, ABC Areal Mono and Semi Mono by Dinamo, from those of this Mac. They may
# be used on the website but must not be in this repository, so this runs before each deployment.
# Usage: site/fonts.sh [folder for the fonts, site/fonts by default]

set -o errexit
set -o nounset
set -o pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
readonly folder="${1:-site/fonts}"
readonly fonts="${T_SHIRT_FONTS:-${HOME}/Library/Fonts}"
tools=$(mktemp -d)
trap 'rm -rf "${tools}"' EXIT
python3 -m venv "${tools}"
"${tools}/bin/pip" install --quiet --disable-pip-version-check fonttools==4.60.1 brotli==1.1.0
mkdir -p "${folder}"
make() {
    "${tools}/bin/pyftsubset" "${fonts}/$1.ttf" --flavor=woff2 --layout-features='*' \
        --unicodes="U+0020-007E,U+00A0-00FF,U+2013,U+2014,U+2018-201D,U+2026,U+2318" \
        --output-file="${folder}/$2.woff2"
}
make ABCArealMono-Regular mono-regular
make ABCArealMono-Medium mono-medium
make ABCArealSemiMono-Medium semi-medium
