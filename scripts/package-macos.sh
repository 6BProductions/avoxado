#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -s)" != Darwin ]]; then
    echo "Build the macOS preview on a Mac with the Xcode Command Line Tools." >&2
    exit 1
fi

# Same feature set as the Windows release and the non-Linux CI matrix:
# no sherpa lane, and `continuous` named explicitly because
# --no-default-features drops it.
cargo build --release --locked --no-default-features --features gui,continuous
build_dir="${CARGO_TARGET_DIR:-target}/release"
bundle="$build_dir/Avoxado.app"
version="$("$build_dir/avoxado" --version)"
version="${version#avoxado }"

install -d "$bundle/Contents/MacOS"
install -m 755 "$build_dir/avoxado" "$bundle/Contents/MacOS/avoxado"
install -m 644 scripts/macos/Info.plist "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist"
codesign --force --sign - "$bundle"
codesign --verify --strict "$bundle"
ditto -c -k --keepParent "$bundle" "$build_dir/avoxado-macos-$(uname -m).zip"
