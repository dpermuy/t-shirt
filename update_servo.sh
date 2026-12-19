#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Merges Servo's latest changes into the current branch.
# Usage: ports/tee/update_servo.sh
#
# Prints merged=yes or merged=no, and adds the same line to $GITHUB_OUTPUT when that is set. When
# T-Shirt's changes and Servo's conflict, it lists the files that conflict and fails: those need a
# person. On a Mac of your own the merge is left half done for you to finish; on GitHub it is
# undone.

set -o errexit
set -o nounset
set -o pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
readonly servo="https://github.com/servo/servo.git"
readonly message="Merge latest Servo changes"

say() {
    echo "$1"
    if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
        echo "$1" >> "${GITHUB_OUTPUT}"
    fi
}

if ! git diff --quiet HEAD; then
    echo "Commit or stash your changes first." >&2
    exit 1
fi
if ! git remote get-url upstream > /dev/null 2>&1; then
    git remote add upstream "${servo}"
fi
git fetch --no-tags upstream main

if git merge-base --is-ancestor upstream/main HEAD; then
    echo "T-Shirt already has Servo's latest changes."
    say "merged=no"
    exit 0
fi
echo "Merging $(git rev-list --count HEAD..upstream/main) changes of Servo."
if ! git merge --no-edit --message "${message}" upstream/main; then
    conflicts=$(git diff --name-only --diff-filter=U)
    echo "These files have changes of both T-Shirt and Servo that need a person:" >&2
    echo "${conflicts}" >&2
    if [[ -z "${CI:-}" ]]; then
        echo "Resolve them, then run git commit, or give up with git merge --abort." >&2
        exit 1
    fi
    git merge --abort
    if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
        {
            echo "### Servo's latest changes conflict with T-Shirt's"
            echo
            echo "Merge them by hand: run \`ports/tee/update_servo.sh\` on a Mac. These files conflict:"
            echo
            echo "${conflicts}" | sed 's/^/- /'
        } >> "${GITHUB_STEP_SUMMARY}"
    fi
    exit 1
fi
say "merged=yes"
