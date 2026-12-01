#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fetch the prebuilt sherpa-onnx shared libraries for a Linux build and
# point the sherpa-onnx-sys build script at them.
#
# Why a script at all? Left alone, the build script downloads its archive
# into target/sherpa-onnx-prebuilt/. rust-cache deletes every file under
# target/ that sits outside Cargo's own build directories when it saves and
# keeps the empty folders, so the next run restores a skeleton next to the
# cached build-script run that still names it. Cargo then links against a
# folder with no libraries ("unable to find library -lsherpa-onnx-c-api")
# and never downloads again, because nothing it fingerprints has changed.
#
# Unpacking outside target/ and passing the folder through
# SHERPA_ONNX_LIB_DIR closes that gap from both sides: the libraries exist
# before cargo starts, and because the build script declares the variable
# with rerun-if-env-changed, a cached run from before it was set is
# repeated instead of reused.
#
# Usage: scripts/fetch-sherpa-onnx.sh [DEST_DIR]
#   DEST_DIR  where to unpack (default: $RUNNER_TEMP/sherpa-onnx).
# Output: exactly one line on stdout, `SHERPA_ONNX_LIB_DIR=<dir>`, ready for
# $GITHUB_ENV; progress and errors go to stderr.
set -euo pipefail

if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
    echo "fetch-sherpa-onnx: unsupported platform $(uname -s)-$(uname -m) (Linux x86_64 only)" >&2
    exit 2
fi

if [ "$#" -gt 1 ]; then
    echo "usage: $0 [DEST_DIR]" >&2
    exit 2
fi
# `${var:+...}` keeps `set -u` quiet where RUNNER_TEMP is not set.
dest="${1:-${RUNNER_TEMP:+$RUNNER_TEMP/sherpa-onnx}}"
if [ -z "$dest" ]; then
    echo "fetch-sherpa-onnx: pass DEST_DIR, or run where RUNNER_TEMP is set" >&2
    exit 2
fi

# Read the version from Cargo.lock so a dependency bump carries over
# without a second place to edit.
root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(awk -F'"' '
    /^name = "sherpa-onnx-sys"$/ { package = 1; next }
    package && /^version = / { print $2; exit }
' "$root/Cargo.lock")"
if [ -z "$version" ]; then
    echo "fetch-sherpa-onnx: sherpa-onnx-sys is not in $root/Cargo.lock" >&2
    exit 1
fi

# The same release asset the build script would download for this target.
name="sherpa-onnx-v$version-linux-x64-shared-lib"
url="https://github.com/k2-fsa/sherpa-onnx/releases/download/v$version/$name.tar.bz2"
archive="$dest/$name.tar.bz2"
lib_dir="$dest/$name/lib"

mkdir -p "$dest"
echo "fetching $url" >&2
# Retries cover a dropped connection; the .part name keeps a cut-short
# download from passing as the archive.
curl --fail --location --silent --show-error \
    --retry 5 --retry-delay 2 --retry-all-errors \
    --output "$archive.part" "$url"
mv "$archive.part" "$archive"

# Unpack fresh, so a leftover from an earlier run can never stand in for
# this archive, then check for what the linker is asked for.
rm -rf "$dest/$name"
tar -xjf "$archive" -C "$dest"
for so in libsherpa-onnx-c-api.so libonnxruntime.so; do
    if [ ! -f "$lib_dir/$so" ]; then
        echo "fetch-sherpa-onnx: $name.tar.bz2 has no lib/$so" >&2
        exit 1
    fi
done

echo "unpacked: $(ls "$lib_dir" | tr '\n' ' ')" >&2
echo "SHERPA_ONNX_LIB_DIR=$lib_dir"
