"""Temporary: put timers into usr_08 (tests/inbox.rs) and into the mailbox mirror."""
import re, sys
root = sys.argv[1]
p = root + "/crates/fini-app/tests/inbox.rs"
s = open(p).read()
i = s.index("fn usr_08_done_reflects_within_one_frame_with_500ms_latency"); j = s.index("\n}\n", i)
f = s[i:j]
def once(a, b):
    global f
    assert f.count(a) == 1, a
    f = f.replace(a, b)
once("        let t0 = Instant::now();\n", '''        // the same frame again, with nothing changed
        let (i0, ic) = (Instant::now(), cpu_us());
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        let (idle, idle_cpu) = (i0.elapsed(), cpu_us() - ic);
        eprintln!("ACTION");
        let c0 = cpu_us();
        let t0 = Instant::now();
''')
once("        vcx.update(|w, _| w.refresh());\n        vcx.run_until_parked();\n        times.push(t0.elapsed());\n", '''        let (action, c1) = (t0.elapsed(), cpu_us());
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        times.push(t0.elapsed());
        let c2 = cpu_us();
        eprintln!("USR08 {} {} {} {} {} {}", action.as_micros(), (*times.last().unwrap() - action).as_micros(), c1 - c0, c2 - c1, idle.as_micros(), idle_cpu);
''')
s = s[:i] + f + s[j:] + '''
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
'''
open(p, "w").write(s)
p = root + "/crates/fini-app/src/integration/mirror.rs"
s = open(p).read()
s, n = re.subn(r"(?m)^(pub fn mirror\(.*\{)$", r'''\1
    struct T(std::time::Instant);
    impl Drop for T {
        fn drop(&mut self) {
            eprintln!("MIRROR {}", self.0.elapsed().as_micros());
        }
    }
    let _t = T(std::time::Instant::now());''', s, count=1)
print("mirror timer:", n)
open(p, "w").write(s)
