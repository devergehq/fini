#!/usr/bin/env bash
# Temporary: usr_08 inside `cargo test --workspace`, as CI runs it, with a fixed piece of work beside it.
set -euo pipefail
W="$RUNNER_TEMP/w"; export CARGO_TARGET_DIR="$PWD/target"
git fetch -q origin master
git worktree add -q --detach "$W" 8f6872a
python3 .github/measure.py "$W"
python3 .github/fixed.py "$W"
sysctl -n machdep.cpu.brand_string hw.ncpu
cd "$W"
cargo build --workspace > "$RUNNER_TEMP/build.txt" 2>&1 || { tail -20 "$RUNNER_TEMP/build.txt"; exit 1; }
for n in 1 2 3; do
  cargo test --workspace --no-fail-fast -- --nocapture > "$RUNNER_TEMP/t.txt" 2>&1 || true
  uptime
  python3 - "$RUNNER_TEMP/t.txt" "$n" <<'P'
import re, sys
s = open(sys.argv[1], errors="replace").read()
r = [list(map(int, m)) for m in re.findall(r"USR08 (\d+) (\d+) (\d+) (\d+) \d+ \d+", s)]
k = [list(map(int, m)) for m in re.findall(r"FIXED (\d+) (\d+)", s)]
ms = lambda v: " ".join(f"{x/1000:5.1f}" for x in v)
print(f"ASCI run {sys.argv[2]} best wall {min(a+f for a,f,_,_ in r)/1000:.1f}" if r else "ASCI no figures")
print("  wall      ", ms(a + f for a, f, _, _ in r)); print("  cpu       ", ms(a + f for _, _, a, f in r))
print("  fixed wall", ms(w for w, _ in k)); print("  fixed cpu ", ms(c for _, c in k))
P
done
