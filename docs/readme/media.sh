#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Draws the README's animation and the website's clips. Needs ffmpeg, the Xcode command line tools
# and the app's fonts.
# Usage: docs/readme/media.sh

set -o errexit
set -o nounset
set -o pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
swiftc -O docs/readme/tour.swift -o "${work}/tour"
mkdir -p site/media

"${work}/tour" | ffmpeg -v error -y -f rawvideo -pix_fmt rgba -s 1200x750 -r 25 -i - -filter_complex \
    "fps=20,format=rgb24,split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
    -loop 0 docs/readme/how-it-works.gif &

# A clip's name, its start and end in the tour, and the moment that its still picture shows.
clip() {
    "${work}/tour" clip "$2" "$3" | ffmpeg -v error -y -f rawvideo -pix_fmt rgba -s 996x860 -r 30 -i - \
        -c:v libx264 -preset slow -crf 21 -pix_fmt yuv420p -movflags +faststart -an "site/media/$1.mp4"
    ffmpeg -v error -y -ss "$4" -i "site/media/$1.mp4" -frames:v 1 -q:v 3 "site/media/$1.jpg"
}
clip tees 0.65 8.7 7.6 &
clip notes 9.7 13.5 3.4 &
clip address 13.65 18.5 2.8 &
clip copy 18.7 22.7 2.8 &
clip private 23.1 27.9 3.1 &
clip sync 34.7 39.3 4.2 &
clip themes 40.3 47.9 1.9 &
wait
