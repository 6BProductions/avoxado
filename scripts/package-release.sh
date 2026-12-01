#!/usr/bin/env sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Package a release: binary + docs + license pack + optional extras.
# Usage: scripts/package-release.sh [version]
# Output: dist/avoxado-<version>-<arch>-linux.tar.gz
set -eu

version="${1:-$(grep -m1 '^version' Cargo.toml | tr -d ' "version=' )}"
arch="$(uname -m)"
out="dist/avoxado-${version}-${arch}-linux"
stage="$out/stage"

echo "building release (mic + gui)…"
cargo build --release --features mic -j 3

rm -rf "$stage"
mkdir -p "$stage/optional-extras"
cp target/release/avoxado "$stage/avoxado"
cp README.md "$stage/README.md"
# License compliance travels with the binary: the AGPL for the app (AGPL
# §4 asks the license to accompany the object code) and the third-party
# notices for everything statically inside it — plus, via those notices,
# the texts governing the shared sherpa-onnx (Apache-2.0) and onnxruntime
# (MIT) libraries shipped beside it.
cp LICENSE-AGPL "$stage/LICENSE-AGPL"
python3 scripts/write-third-party-notices.py
cp THIRD-PARTY-NOTICES.md "$stage/THIRD-PARTY-NOTICES.md"
# Shared sherpa-onnx runtime libraries: the ONNX lane links the prebuilt
# shared libs (static mode corrupts the heap against whisper's C++
# runtime). The binary carries an $ORIGIN rpath, so
# shipping them next to it keeps the folder self-contained.
# Release CI sets SHERPA_ONNX_LIB_DIR (scripts/fetch-sherpa-onnx.sh): take
# them from there, since cargo may reuse a cached build-script run and so
# not have refreshed target/release/. Either way a missing library would
# ship an ONNX lane that cannot start, so it stops the packaging here.
sherpa_lib_dir="${SHERPA_ONNX_LIB_DIR:-target/release}"
for so in libsherpa-onnx-c-api.so libsherpa-onnx-cxx-api.so libonnxruntime.so; do
    cp "$sherpa_lib_dir/$so" "$stage/$so"
done
# The artwork: the PNG masters plus the rendered window-icon sizes, so a
# .desktop entry or an icon-theme install can reference the same marks
# the app serves.
mkdir -p "$stage/icons"
cp assets/icons/avoxado-app.png assets/icons/avoxado-tray.png \
   assets/icons/avoxado-tray-mono.png assets/icons/avoxado-app-128.png \
   assets/icons/avoxado-app-256.png "$stage/icons/"

# Optional extras: only for users who want raw push-to-talk on Wayland.
cp assets/udev/60-avoxado.rules "$stage/optional-extras/"

cat > "$stage/TRIGGER-KEYS.txt" << 'EOF'
Avoxado trigger keys — no privileges required for the default path
=================================================================

DEFAULT (no setup): open the GUI (`./avoxado gui`) and press Start/Stop.

COMPOSITOR SHORTCUT (no privileges, works everywhere):
  1. run:  ./avoxado            (the daemon; keep it running)
  2. in your desktop's keyboard settings, bind a custom shortcut:
       <your-key>  ->  /path/to/avoxado start
     and another to:  /path/to/avoxado stop
     (or a single toggle key to: /path/to/avoxado start ; /path/to/avoxado stop
      via a tiny shell function if you prefer one-key toggle)
  This talks to the daemon's local control socket — no sudo, no groups.

RAW PUSH-TO-TALK (optional, for hold-a-key-anywhere):
  Reading raw keyboard events on Wayland is a kernel anti-keylogger
  boundary, so it needs the `input` group:
     sudo usermod -aG input $USER   (log out and back in)
  and, if /dev/uinput is not already seat-granted on your distro:
     sudo cp optional-extras/60-avoxado.rules /etc/udev/rules.d/
     sudo udevadm control --reload
  Neither is required unless you want this mode.
EOF

echo "packaging…"
tar -czf "$out.tar.gz" -C "$stage" .
rm -rf "$out"
echo "dist/avoxado-${version}-${arch}-linux.tar.gz ready"
