#!/usr/bin/env bash
# Take Fini.app out of the zip the release's build job made, for the signing job.
#
#   scripts/unwrap-app.sh <zip> <sha256> <folder>
#
# Stops unless the zip has that checksum and holds Fini.app alone, without links: the
# bundle has none, and signing writes files into it.
set -euo pipefail
ZIP="$1"; SUM="$2"; OUT="$3"
fail() { echo "::error::$1"; exit 1; }
[[ "$SUM" =~ ^[0-9a-f]{64}$ ]] || fail "the build job gave no checksum"
[[ "$(shasum -a 256 "$ZIP" | cut -d' ' -f1)" == "$SUM" ]] || fail "this is not the app the build job made"
mkdir "$OUT"
ditto -x -k "$ZIP" "$OUT"
[[ "$(ls -A "$OUT")" == Fini.app && -d "$OUT/Fini.app" ]] || fail "the zip does not hold Fini.app alone"
[[ -z "$(find "$OUT" ! -type f ! -type d)" ]] || fail "Fini.app holds something that is no file or folder"
