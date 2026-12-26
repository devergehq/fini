"""Temporary: one line per B20K run read from stdin."""
import statistics as st, sys
r, m, on = [], 0, False
for l in sys.stdin:
    if "B-START" in l: m, on = 0, True
    elif "B-DONE" in l: on = False
    elif on and "MIRROR " in l: m += int(l.split("MIRROR ")[1].split()[0])
    elif "B20K " in l: r.append([m] + [int(x) for x in l.split("B20K ")[1].split()])
    elif "panicked" in l or "assertion" in l: print(l.strip()[:200])
if r:
    f = lambda k: f"{st.median(x[k] for x in r)/1000:.2f} ({min(x[k] for x in r)/1000:.2f}-{max(x[k] for x in r)/1000:.2f})"
    print(sys.argv[1], f"n={len(r)} ms median (range): Done in the key press {f(1)}, of it mirror {f(0)} | badge counts {f(3)} | frame {f(2)} | second mirror {f(4)} | frame again {f(5)}")
