#!/usr/bin/env bash
# Temporary: usr_28's 20 searches in order, and what a first search costs. $1: the commit.
set -euo pipefail
HERE="$PWD"; W="$RUNNER_TEMP/w"; O="$RUNNER_TEMP/out"; mkdir "$O"; export CARGO_TARGET_DIR="$HERE/target"
git fetch -q origin master fini/idle-redraw
git worktree add -q --detach "$W" "$1"
sysctl -n machdep.cpu.brand_string
python3 - "$W/crates/fini-app/tests/app/usr.rs" <<'PATCH'
import sys
s = open(sys.argv[1]).read(); a = "        let (pp, sp, pw, sw) = (p95(pal.clone())"
assert s.count(a) == 1
line = '        eprintln!("SEARCH20 {}", search.iter().map(|d| format!("{:.1}", d.as_secs_f64() * 1e3)).collect::<Vec<_>>().join(" "));\n'
open(sys.argv[1], "w").write(s.replace(a, line + a))
PATCH
cp .github/first_search.rs "$W/crates/fini-app/tests/first_search.rs"
cd "$W"
T=usr::budgets::usr_28_palette_within_50ms_and_local_search_within_200ms_on_50k_cache
cargo test -p fini-app --test app --test first_search --no-run > "$O/log" 2>&1 || { grep -A12 "^error" "$O/log" | head -60; exit 1; }
for r in 1 2 3 4 5 6; do cargo test -q -p fini-app --test app -- --exact $T --nocapture > "$O/a" 2>&1 || true; grep -aE "SEARCH20" "$O/a" | sed "s/^/alone $r /" || echo "alone $r: no figures"; done
for r in 1 2 3 4; do cargo test -q -p fini-app --test app -- --nocapture > "$O/a" 2>&1 || true; grep -aoE "SEARCH20.*" "$O/a" | sed "s/^/program $r /" || echo "program $r: no figures"; done
for r in 1 2 3; do cargo test -q -p fini-app --test first_search -- --nocapture > "$O/a" 2>&1 || cat "$O/a"; grep -aE "SAME|FIRST|PART" "$O/a" | sed "s/^/debug $r /"; done
cargo test -p fini-app --test first_search --release --no-run > "$O/log" 2>&1 || { grep -A12 "^error" "$O/log" | head -60; exit 1; }
for r in 1 2 3; do cargo test -q -p fini-app --release --test first_search -- --nocapture > "$O/a" 2>&1 || cat "$O/a"; grep -aE "SAME|FIRST|PART" "$O/a" | sed "s/^/optimised $r /"; done
