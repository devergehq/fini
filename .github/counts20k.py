"""Temporary: one line per B20K run read from stdin."""
import statistics as st, sys
r, m, c, n, on = [], 0, 0, 0, False
for l in sys.stdin:
    if "B-START" in l: m, c, n, on = 0, 0, 0, True
    elif "B-FRAME" in l: on = False
    elif on and "MIRROR " in l: m += int(l.split("MIRROR ")[1].split()[0])
    elif on and "COUNTS " in l: c += int(l.split("COUNTS ")[1].split()[0]); n += 1
    elif "B20K " in l: r.append([m, c] + [int(x) for x in l.split("B20K ")[1].split()] + [n])
    elif "panicked" in l or "assertion" in l: print(l.strip()[:200])
if r:
    f = lambda k: f"{st.median(x[k] for x in r)/1000:.2f} ({min(x[k] for x in r)/1000:.2f}-{max(x[k] for x in r)/1000:.2f})"
    print(sys.argv[1], f"n={len(r)} ms median (range): key press and its frame {f(2)}, of it mirror {f(0)}, sidebar counts {f(1)} in {r[-1][8]} calls | a frame alone {f(3)}, again {f(6)} | badge counts {f(4)} | UI loop's mirror {f(5)} | scroll {f(7)}")
