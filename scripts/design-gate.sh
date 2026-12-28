#!/usr/bin/env bash
# Pixel gate (docs/design/PARITY.md): render the live offline app offscreen in
# every frame of docs/design/parity/thresholds.json and fail when a render
# differs from its frame by more than the stored threshold. The renders and
# side-by-sides land in target/design-diff/.
#
#   bash scripts/design-gate.sh            # every frame
#   bash scripts/design-gate.sh <frame>    # one frame
#
# The check is tests/app/pixels.rs, so `cargo test --workspace` (and
# scripts/m1-check.sh) runs it too. For a live screen capture beside a frame
# while iterating, use scripts/design-diff.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
unset RUSTUP_TOOLCHAIN RUSTUP_TOOLCHAIN_SOURCE
frame=${1:-}
filter=pixels_${frame//-/_}
out=$(cargo test -q -p fini-app --test app "$filter" -- --nocapture --test-threads=1 2>&1) && st=0 || st=$?
# With -q the runner's progress dots stand before a result line.
lines=$(grep -oE 'DESIGN-GATE frame=.*' <<<"$out") || true
[ -z "$lines" ] || printf '%s\n' "$lines"
[ "$st" -eq 0 ] || { grep -E 'panicked|error' <<<"$out" | head -20; exit 1; }
[ -n "$lines" ] || { echo "design-gate: no frame was compared${frame:+ for \"$frame\"}" >&2; exit 1; }
