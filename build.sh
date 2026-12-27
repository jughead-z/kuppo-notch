#!/usr/bin/env bash
# Runs cargo with output in the temp folder (something locks files in this one mid-build).
# Usage: ./build.sh check | test | build --release
cd "$(dirname "$0")" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$(cygpath -m "$LOCALAPPDATA")/Temp/notch-target"
cargo "$@"
