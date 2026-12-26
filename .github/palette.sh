#!/usr/bin/env bash
# Temporary: usr_28 alone and beside the rest of its test program, wall and CPU time.
set -euo pipefail
python3 - <<'P'
p = "crates/fini-app/tests/app/usr.rs"
s = open(p).read()
i = s.index("fn usr_28_palette_within"); h, f = s[:i], s[i:]
def once(a, b):
    global f
    assert f.count(a) == 1, a
    f = f.replace(a, b)
once("            let t0 = Instant::now();\n            press(&mut m, \"cmd-k\");\n", "            let c0 = cpu_us();\n            let t0 = Instant::now();\n            press(&mut m, \"cmd-k\");\n")
once("            pal.push(t0.elapsed());\n", "            pal.push(t0.elapsed());\n            eprintln!(\"PAL {} {}\", pal.last().unwrap().as_micros(), cpu_us() - c0);\n")
once("            let t0 = Instant::now();\n            press(&mut m, \"enter\");\n", "            let c0 = cpu_us();\n            let t0 = Instant::now();\n            press(&mut m, \"enter\");\n")
once("            search.push(t0.elapsed());\n", "            search.push(t0.elapsed());\n            eprintln!(\"SEA {} {}\", search.last().unwrap().as_micros(), cpu_us() - c0);\n")
open(p, "w").write(h + f + '''
#[repr(C)]
struct Ts(i64, i64);
extern "C" {
    fn clock_gettime(id: i32, t: *mut Ts) -> i32;
}
/// This thread's CPU time, in microseconds (macOS CLOCK_THREAD_CPUTIME_ID).
fn cpu_us() -> i64 {
    let mut t = Ts(0, 0);
    assert_eq!(unsafe { clock_gettime(16, &mut t) }, 0);
    t.0 * 1_000_000 + t.1 / 1000
}
''')
P
O="$RUNNER_TEMP/out"; mkdir "$O"
cargo test -p fini-app --test app --no-run
T=usr::budgets::usr_28_palette_within_50ms_and_local_search_within_200ms_on_50k_cache
for n in $(seq 1 30); do cargo test -q -p fini-app --test app -- --exact "$T" --nocapture > "$O/alone.$n" 2>&1 || true; done
for n in $(seq 1 12); do cargo test -q -p fini-app --test app -- --nocapture > "$O/program.$n" 2>&1 || true; done
python3 - "$O" <<'P'
import glob, re, sys
print("ms; min / median / max over all samples")
for kind in ("alone", "program"):
    for tag, limit in (("PAL", 50), ("SEA", 200)):
        r, over, runs = [], 0, 0
        for f in glob.glob(f"{sys.argv[1]}/{kind}.*"):
            v = [(int(a) / 1000, int(b) / 1000) for a, b in re.findall(tag + r" (\d+) (\d+)", open(f, errors="replace").read())]
            runs += bool(v); over += any(w > limit for w, _ in v); r += v
        for name, k in (("wall", 0), ("cpu", 1)):
            x = sorted(q[k] for q in r)
            if x: print(f"{kind:8}{tag} {name:5}runs {runs:3}  over {limit} ms: {over:2}  {x[0]:7.1f} /{x[len(x)//2]:7.1f} /{x[-1]:7.1f}")
P
