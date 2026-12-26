"""Temporary: time Inbox::sidebar_counts."""
import re, sys
p = sys.argv[1] + "/crates/fini-triage/src/counts.rs"
s = open(p).read()
s, n = re.subn(r"(?m)^(    pub fn sidebar_counts\(.*\{)$", r'''\1
        struct T(std::time::Instant);
        impl Drop for T {
            fn drop(&mut self) {
                eprintln!("COUNTS {}", self.0.elapsed().as_micros());
            }
        }
        let _t = T(std::time::Instant::now());''', s)
assert n == 1
open(p, "w").write(s)
