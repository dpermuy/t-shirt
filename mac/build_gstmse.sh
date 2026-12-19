#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Builds GStreamer's MSE library (libgstmse-1.0) from the official source of the installed GStreamer
# version, with gstmse-unlock.patch, which fixes a deadlock that every page with separate audio and
# video source buffers runs into. The result replaces the framework's copy in the app.
#
# Usage: ports/tee/mac/build_gstmse.sh <output dylib>

set -o errexit
set -o nounset
set -o pipefail

readonly version="1.28.10"
readonly sha256="d1f977b31a955f2e4056bf76e4140aedb6514dd4ac6cf827677053b6778b37ae"
readonly framework="/Library/Frameworks/GStreamer.framework/Versions/1.0"
readonly output="$1"

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
readonly patch_file="${PWD}/ports/tee/mac/gstmse-unlock.patch"
readonly work="${PWD}/target/gstmse-${version}"
readonly source="${work}/gst-plugins-bad-${version}"
readonly tarball="${work}/gst-plugins-bad-${version}.tar.xz"
readonly build="${work}/build"

installed=$(sed -n 's/^Version: //p' "${framework}/lib/pkgconfig/gstreamer-mse-1.0.pc")
if [[ "${installed}" != "${version}" ]]; then
    echo "build_gstmse.sh is for GStreamer ${version}, but ${installed} is installed." >&2
    exit 1
fi

mkdir -p "${work}"
if [[ ! -f "${tarball}" ]]; then
    curl --fail --location --silent --show-error --output "${tarball}.part" \
        "https://gstreamer.freedesktop.org/src/gst-plugins-bad/gst-plugins-bad-${version}.tar.xz"
    mv "${tarball}.part" "${tarball}"
fi
echo "${sha256}  ${tarball}" | shasum -a 256 --check --status

rm -rf "${source}" "${build}"
tar -xJf "${tarball}" -C "${work}" "gst-plugins-bad-${version}/gst-libs/gst/mse"
patch --quiet --directory "${source}" --strip 1 < "${patch_file}"

readonly mse="${source}/gst-libs/gst/mse"
mkdir -p "${build}/gst/mse"
cat > "${build}/config.h" <<EOF
#define PACKAGE "gst-plugins-bad"
#define VERSION "${version}"
#define GST_API_VERSION "1.0"
EOF

# The enumeration types, as meson's gnome.mkenums_simple() makes them.
mkenums() {
    local name="$1" decorator="$2"
    shift 2
    python3 "${framework}/bin/glib-mkenums" \
        --fhead "#pragma once\n#include <gst/mse/mse-prelude.h>\n#include <glib-object.h>\nG_BEGIN_DECLS\n" \
        --fprod "\n/* enumerations from \"@basename@\" */\n" \
        --vhead "${decorator} GType @enum_name@_get_type (void);\n#define @ENUMPREFIX@_TYPE_@ENUMSHORT@ (@enum_name@_get_type())\n" \
        --ftail "G_END_DECLS\n" \
        "$@" > "${build}/gst/mse/${name}.h"
    python3 "${framework}/bin/glib-mkenums" \
        --fhead "#ifdef HAVE_CONFIG_H\n#include \"config.h\"\n#endif\n#include \"${name}.h\"\n#define C_ENUM(v) ((gint) v)\n#define C_FLAGS(v) ((guint) v)\n" \
        --fprod "\n/* enumerations from \"@basename@\" */\n#include \"@filename@\"\n" \
        --vhead "GType\n@enum_name@_get_type (void)\n{\n  static gsize gtype_id = 0;\n  static const G@Type@Value values[] = {" \
        --vprod "    { C_@TYPE@(@VALUENAME@), \"@VALUENAME@\", \"@valuenick@\" }," \
        --vtail "    { 0, NULL, NULL }\n  };\n  if (g_once_init_enter (&gtype_id)) {\n    GType new_type = g_@type@_register_static (g_intern_static_string (\"@EnumName@\"), values);\n    g_once_init_leave (&gtype_id, new_type);\n  }\n  return (GType) gtype_id;\n}\n" \
        "$@" > "${build}/gst/mse/${name}.c"
}
mkenums mse-enumtypes GST_MSE_API \
    "${mse}/gstmediasource.h" "${mse}/gstsourcebuffer.h" "${mse}/gstsourcebufferlist.h" \
    "${mse}/gstmsesrc.h" "${mse}/mse.h" "${mse}/mse-prelude.h"
mkenums mse-enumtypes-private GST_MSE_PRIVATE \
    "${mse}"/*-private.h

readonly pkg_config="${framework}/bin/pkg-config"
export PKG_CONFIG_PATH="${framework}/lib/pkgconfig"
# shellcheck disable=SC2207
cflags=($("${pkg_config}" --cflags gstreamer-base-1.0 gstreamer-app-1.0))
# shellcheck disable=SC2207
libs=($("${pkg_config}" --libs gstreamer-base-1.0 gstreamer-app-1.0))

objects=()
for file in "${mse}"/*.c "${build}"/gst/mse/*.c; do
    object="${build}/$(basename "${file}" .c).o"
    clang -c -O2 -arch arm64 -fPIC -fvisibility=hidden -mmacosx-version-min=11.0 \
        -DHAVE_CONFIG_H -DBUILDING_GST_MSE -DGST_USE_UNSTABLE_API '-DG_LOG_DOMAIN="GStreamer-MSE"' \
        -I"${build}" -I"${build}/gst/mse" -I"${source}/gst-libs" -I"${mse}" "${cflags[@]}" \
        -o "${object}" "${file}"
    objects+=("${object}")
done

mkdir -p "$(dirname "${output}")"
clang -dynamiclib -arch arm64 -mmacosx-version-min=11.0 \
    -install_name "@rpath/libgstmse-1.0.0.dylib" \
    -compatibility_version 2811.0.0 -current_version 2811.0.0 \
    -o "${output}" "${objects[@]}" "${libs[@]}"
# The library finds the other GStreamer libraries next to it, as the bundled ones do.
otool -l "${output}" | awk '/LC_RPATH/ { getline; getline; print $2 }' | while read -r rpath; do
    install_name_tool -delete_rpath "${rpath}" "${output}"
done
install_name_tool -add_rpath "@loader_path" "${output}"
