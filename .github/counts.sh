#!/usr/bin/env bash
# Temporary: a Done, a redraw and a scroll over 20,000 messages, before and after fini/sidebar-counts.
set -euo pipefail
HERE="$PWD"; W="$RUNNER_TEMP/w"; B="$RUNNER_TEMP/bins"; mkdir "$B"; export CARGO_TARGET_DIR="$HERE/target"
git fetch -q origin master fini/sidebar-counts
git worktree add -q --detach "$W" 1e04b6f
sysctl -n machdep.cpu.brand_string
for c in before after; do
  if [ "$c" = before ]; then r=1e04b6f~1; else r=1e04b6f; fi
  git -C "$W" checkout -q -f --detach "$r"
  python3 .github/measure.py "$W"; python3 .github/counts.py "$W"; cat .github/counts20k.rs >> "$W/crates/fini-app/tests/inbox.rs"
  for p in dev release; do
    (cd "$W" && cargo test -p fini-app --test inbox --profile "$p" --no-run --message-format=json 2> "$B/log" > "$B/json") || { tail -20 "$B/log"; exit 1; }
    cp "$(python3 -c 'import json,sys; print([m["executable"] for m in map(json.loads, open(sys.argv[1])) if m.get("executable") and m["target"]["name"]=="inbox"][-1])' "$B/json")" "$B/$p.$c"
  done
done
cd "$W/crates/fini-app"
run() { "$B/$2.$3" --exact bench_done_on_20k --nocapture 2>&1 | python3 "$HERE/.github/counts20k.py" "$1 $2 $3"; }
for n in 1 2 3; do run "$n" release before; run "$n" release after; done
run 1 dev before; run 1 dev after
