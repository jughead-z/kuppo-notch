#!/usr/bin/env bash
# Builds the exe people download into dist/. Same as a normal release build, except that the
# builder's home folder (and so their user name) is kept out of the file.
cd "$(dirname "$0")" || exit 1
home="$(cygpath -w "$HOME")"
./build.sh build --release --locked \
  --config "target.x86_64-pc-windows-gnullvm.rustflags=['--remap-path-prefix=$home=~']" || exit 1
mkdir -p dist
cp "$LOCALAPPDATA/Temp/notch-target/x86_64-pc-windows-gnullvm/release/notch.exe" dist/Notch.exe || exit 1
if grep -qai "$(basename "$HOME")" dist/Notch.exe; then
  echo "dist/Notch.exe contains your user name" >&2
  exit 1
fi
(cd dist && sha256sum Notch.exe)
