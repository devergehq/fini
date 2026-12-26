#!/usr/bin/env bash
# Temporary: the parts of a mirror, and a Done with its frame, at three mailbox sizes. $1: the commit. Optimised.
set -euo pipefail
HERE="$PWD"; W="$RUNNER_TEMP/w"; O="$RUNNER_TEMP/out"; mkdir "$O"; export CARGO_TARGET_DIR="$HERE/target"
git fetch -q origin master fini/idle-redraw
git worktree add -q --detach "$W" "$1"
sysctl -n machdep.cpu.brand_string
python3 .github/measure.py "$W"; python3 .github/counts.py "$W"
F="$W/crates/fini-app/tests/inbox.rs"
sed 's/0\.\.20_000usize/0..std::env::var("MAILS").unwrap().parse::<usize>().unwrap()/' .github/counts20k.rs >> "$F"; cat .github/split.rs >> "$F"
(cd "$W" && cargo test -p fini-app --test inbox --release --no-run --message-format=json 2> "$O/log" > "$O/json") || { grep -A12 "^error" "$O/log" | head -60; exit 1; }
B=$(python3 -c 'import json,sys; print([m["executable"] for m in map(json.loads, open(sys.argv[1])) if m.get("executable") and m["target"]["name"]=="inbox"][-1])' "$O/json")
cd "$W/crates/fini-app"
for r in 1 2 3; do for n in 2000 5000 20000; do
  MAILS=$n "$B" --exact bench_mirror_split --nocapture 2>&1 | python3 -c '
import sys, statistics as st
r = [[int(x) for x in l.split("SPLIT ")[1].split()] for l in sys.stdin if "SPLIT " in l]
names = "whole lookup clone insert drop threads sort_time chips index | trial_shared".replace("| ", "").split()
print("SPLITMS", sys.argv[1], " ".join(f"{n}={st.median(x[i] for x in r)/1000:.2f}" for i, n in enumerate(names)) if r else "no figures")
' "round $r mails $n"
  MAILS=$n "$B" --exact bench_done_on_20k --nocapture 2>&1 | python3 "$HERE/.github/counts20k.py" "DONEMS round $r mails $n"
done; done
