#!/usr/bin/env bash
# Temporary: main-thread time per idle minute over 20,000 messages, before ($1) and after ($2), optimised and debug.
set -euo pipefail
HERE="$PWD"; W="$RUNNER_TEMP/w"; B="$RUNNER_TEMP/bins"; mkdir "$B"; export CARGO_TARGET_DIR="$HERE/target"
git fetch -q origin master fini/idle-redraw
git worktree add -q --detach "$W" "$1"
sysctl -n machdep.cpu.brand_string
for c in before after; do
  if [ "$c" = before ]; then r="$1"; else r="$2"; fi
  git -C "$W" checkout -q -f --detach "$r"
  python3 .github/measure.py "$W"; cat .github/idle20k.rs ".github/idle_$c.rs" >> "$W/crates/fini-app/tests/inbox.rs"
  for p in release dev; do
    (cd "$W" && cargo test -p fini-app --test inbox --profile "$p" --no-run --message-format=json 2> "$B/log" > "$B/json") || { tail -20 "$B/log"; exit 1; }
    cp "$(python3 -c 'import json,sys; print([m["executable"] for m in map(json.loads, open(sys.argv[1])) if m.get("executable") and m["target"]["name"]=="inbox"][-1])' "$B/json")" "$B/$p.$c"
  done
done
cd "$W/crates/fini-app"
run() { IDLE_SECONDS=$4 "$B/$2.$3" --exact bench_idle_on_20k --nocapture 2>&1 | python3 -c '
import sys, statistics as st
r = [[int(x) for x in l.split("IDLE ")[1].split()] for l in sys.stdin if "IDLE " in l]
if not r: sys.exit("no figures: " + sys.argv[1])
s = 60 / len(r) / 1000
print(f"IDLEMIN {sys.argv[1]} n={len(r)} s: main thread per idle minute, ms: wall {sum(x[0] for x in r)*s:.1f}, cpu {sum(x[1] for x in r)*s:.1f} | longest block, ms: median {st.median(x[2] for x in r)/1000:.2f}, worst {max(x[2] for x in r)/1000:.2f}")
' "$1 $2 $3"; }
for n in 1 2 3; do run "$n" release before 60; run "$n" release after 60; done
for n in 1 2; do run "$n" dev before 10; run "$n" dev after 60; done
