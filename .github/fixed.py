"""Temporary: a fixed piece of work before each try of usr_08."""
import sys
p = sys.argv[1] + "/crates/fini-app/tests/inbox.rs"; s = open(p).read()
a = '        eprintln!("ACTION");\n'; assert s.count(a) == 1
s = s.replace(a, '        let (w0, k0) = (Instant::now(), cpu_us());\n        fixed_work();\n        eprintln!("FIXED {} {}", w0.elapsed().as_micros(), cpu_us() - k0);\n' + a)
s += '''
/// The same arithmetic every time: how fast is this machine right now?
fn fixed_work() {
    let mut x: u64 = 1;
    for i in 0..1_000_000u64 {
        x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(i));
    }
}
'''
open(p, "w").write(s)
