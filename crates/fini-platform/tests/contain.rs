//! REQ-ATT-36: what goes wrong in the drawing process ends it with a code of
//! its own, never by a signal: a signal is what macOS writes a crash report for.
#![cfg(unix)]

use fini_platform::contain;
use std::process::Command;

fn deeper(n: u64) -> u64 {
    let a = std::hint::black_box([n; 64]);
    if n == u64::MAX { 0 } else { deeper(n + 1) + a[(n % 64) as usize] }
}

/// Not a test of its own: `ends` starts it again with something to do.
#[test]
fn child() {
    let Ok(what) = std::env::var("FINI_TEST_CONTAIN") else { return };
    contain::end_quietly();
    match what.as_str() {
        "stack" => std::thread::spawn(|| println!("{}", deeper(0))).join().unwrap(),
        "abort" => std::process::abort(),
        "memory" => {
            contain::limit_memory(200 << 20);
            let mut held: Vec<Vec<u8>> = vec![];
            for i in 0..400 {
                held.push(vec![i as u8 | 1; 4 << 20]);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            println!("{}", held.len());
        }
        _ => {}
    }
}

fn ends(what: &str) -> Option<i32> {
    Command::new(std::env::current_exe().unwrap()).args(["--exact", "child", "--test-threads=1"]).env("FINI_TEST_CONTAIN", what).output().unwrap().status.code()
}

#[test]
fn att_36_a_fault_ends_the_process_quietly() {
    assert_eq!(ends("nothing"), Some(0));
    assert_eq!(ends("stack"), Some(2), "a full stack");
    assert_eq!(ends("abort"), Some(2), "an abort");
    assert_eq!(ends("memory"), Some(3), "too much memory");
}
