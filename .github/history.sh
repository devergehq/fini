#!/usr/bin/env bash
# Temporary: usr_08 at several commits, on one machine, taking turns.
set -euo pipefail
COMMITS="00e672f 7db5832 71e7fb6 95a8db0 9a75792 734aba1 04c2b58 2be00a3"
QUIET=30 PROGRAM=0 BUSY=0
if [ "$1" = ends ]; then COMMITS="00e672f 04c2b58" QUIET=20 PROGRAM=8 BUSY=15; fi
if [ "$1" = pair ]; then COMMITS="3a3d3a6 bb3c48b" QUIET=30 PROGRAM=10 BUSY=15; fi # PR 72, PR 73
if [ "$1" = master ]; then COMMITS="8f6872a" QUIET=30 PROGRAM=12 BUSY=0; fi
T=usr_08_done_reflects_within_one_frame_with_500ms_latency
HERE="$PWD"; W="$RUNNER_TEMP/w"; B="$RUNNER_TEMP/bins"; O="$RUNNER_TEMP/out"; mkdir "$B" "$O"
export CARGO_TARGET_DIR="$HERE/target"
sysctl -n machdep.cpu.brand_string hw.ncpu
git fetch -q origin master
git worktree add -q --detach "$W" 04c2b58
for c in $COMMITS; do
  git -C "$W" checkout -q -f --detach "$c"
  python3 "$HERE/.github/measure.py" "$W"; python3 "$HERE/.github/fixed.py" "$W"
  if (cd "$W" && cargo test -p fini-app --test inbox --no-run --message-format=json 2> "$O/build.txt" > "$O/build.json"); then
    cp "$(python3 -c 'import json,sys; print([m["executable"] for m in map(json.loads, open(sys.argv[1])) if m.get("executable") and m["target"]["name"]=="inbox"][-1])' "$O/build.json")" "$B/$c"
    echo "built $c at $(date +%T)"
  else echo "BUILD FAILED $c"; tail -20 "$O/build.txt"; fi
done
cd "$W/crates/fini-app"
one() { "$B/$1" --exact "$T" --nocapture > "$O/$2.$1.$3" 2>&1 || true; }
for n in $(seq 1 "$QUIET"); do for c in $COMMITS; do [ ! -f "$B/$c" ] || one "$c" quiet "$n"; done; done
# The whole test program, as CI runs it.
for n in $(seq 1 "$PROGRAM"); do for c in $COMMITS; do "$B/$c" --nocapture > "$O/program.$c.$n" 2>&1 || true; done; done
# Twice as many busy programs as cores.
pids=(); for _ in $(seq 1 $(( $(sysctl -n hw.ncpu) * 2 ))); do yes > /dev/null & pids+=($!); done
for n in $(seq 1 "$BUSY"); do for c in $COMMITS; do one "$c" busy "$n"; done; done
kill "${pids[@]}"
python3 - "$O" $COMMITS <<'P'
import glob, statistics as st, sys
o, commits = sys.argv[1], sys.argv[2:]
print("\nms; best = fastest of a run's seven tries, as the test judges; others = median try")
print(f"{'':16}{'runs':>5}{'best wall':>20}{'over 16.7':>10}{'best cpu':>20}{'action':>8}{'mirror':>8}{'frame':>8}{'idle frame':>11}{'action cpu':>11}{'frame cpu':>10}")
for kind in ("quiet", "program", "busy"):
    for c in commits:
        bw, bc, cols, mir = [], [], [[] for _ in range(6)], []
        for f in glob.glob(f"{o}/{kind}.{c}.*"):
            rows, on, m = [], False, 0
            for l in open(f, errors="replace"):
                if "ACTION" in l: on, m = True, 0
                elif on and "MIRROR " in l: m += int(l.split("MIRROR ")[1].split()[0])
                elif "USR08 " in l:
                    rows.append([int(x) for x in l.split("USR08 ")[1].split()[:6]]); mir.append(m); on = False
            if not rows: continue
            bw.append(min(r[0] + r[1] for r in rows)); bc.append(min(r[2] + r[3] for r in rows))
            for k in range(6): cols[k] += [r[k] for r in rows]
        if not bw: continue
        md = lambda v: st.median(v) / 1000
        rng = lambda v: f"{md(v):.1f} ({min(v)/1000:.1f}-{max(v)/1000:.1f})"
        print(f"{kind+' '+c:16}{len(bw):>5}{rng(bw):>20}{sum(x > 16700 for x in bw):>10}{rng(bc):>20}{md(cols[0]):>8.1f}{md(mir):>8.1f}{md(cols[1]):>8.1f}{md(cols[4]):>11.1f}{md(cols[2]):>11.1f}{md(cols[3]):>10.1f}")
P
python3 - "$O" $COMMITS <<'P'
import glob, sys
for kind in ("quiet", "program"):
    for c in sys.argv[2:]:
        print(f"\n{kind} {c}, a run a line, ms: best try wall, its cpu | fixed arithmetic wall, cpu (median of the run)")
        out = []
        for f in glob.glob(f"{sys.argv[1]}/{kind}.{c}.*"):
            r, k = [], []
            for l in open(f, errors="replace"):
                if "USR08 " in l: r.append([int(x) for x in l.split("USR08 ")[1].split()[:4]])
                elif "FIXED " in l: k.append([int(x) for x in l.split("FIXED ")[1].split()[:2]])
            if r and k:
                b = min(r, key=lambda x: x[0] + x[1]); m = lambda i: sorted(x[i] for x in k)[len(k) // 2]
                out.append((b[0] + b[1], b[2] + b[3], m(0), m(1)))
        for x in sorted(out): print("DIST " + kind + " " + " ".join(f"{v/1000:7.2f}" for v in x))
P
