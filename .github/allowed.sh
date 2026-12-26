#!/usr/bin/env bash
# Temporary: a Done on 20,000 messages before and after fini/allowed-list, optimised and debug.
set -euo pipefail
HERE="$PWD"; W="$RUNNER_TEMP/w"; B="$RUNNER_TEMP/bins"; mkdir "$B"; export CARGO_TARGET_DIR="$HERE/target"
git fetch -q origin fini/allowed-list
git worktree add -q --detach "$W" "7dcfb31"
sysctl -n machdep.cpu.brand_string
for c in "7dcfb31~1" "7dcfb31"; do
  git -C "$W" checkout -q -f --detach "$c"; python3 .github/measure.py "$W"; python3 .github/counts.py "$W"; cat .github/bench20k.rs >> "$W/crates/fini-app/tests/inbox.rs"
  for p in dev release; do
    (cd "$W" && cargo test -p fini-app --test inbox --profile "$p" --no-run --message-format=json 2> "$B/log" > "$B/json") || { tail -20 "$B/log"; exit 1; }
    cp "$(python3 -c 'import json,sys; print([m["executable"] for m in map(json.loads, open(sys.argv[1])) if m.get("executable") and m["target"]["name"]=="inbox"][-1])' "$B/json")" "$B/$p.${c/\~1/-before}"
  done
done
cd "$W/crates/fini-app"
for n in 1 2 3; do for p in release dev; do for c in "7dcfb31-before" "7dcfb31"; do
  "$B/$p.$c" --exact bench_done_on_20k --nocapture 2>&1 | python3 "$HERE/.github/bench20k.py" "$n $p $c"
done; done; done
