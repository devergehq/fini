//! REQ-PLT-23: `fini doctor` exits 0, prints `gpui 0.3.x`, and one status line per account,
//! read from the running app over its socket (a stand-in server here).

use std::io::{BufRead, BufReader, Write};
use std::process::Command;

use fini_mcp::status::{self, AccountStatus, StatusReport};

fn doctor(dir: &std::path::Path, socket: &std::path::Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fini"))
        .arg("doctor")
        .env("FINI_SUPPORT_DIR", dir)
        .env("FINI_SOCKET", socket)
        .output()
        .unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

#[cfg(target_os = "macos")]
#[test]
fn plt_23_doctor_prints_gpui_version_and_one_line_per_account() {
    let dir = tempfile::Builder::new().prefix("rd").tempdir_in(if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() }).unwrap();
    std::fs::write(dir.path().join("fini.db"), vec![0u8; 3 * 1024 * 1024]).unwrap();
    let socket = dir.path().join("mcp.sock");
    let platform = fini_platform::host();
    let listener = fini_mcp::listen(platform.as_ref(), &socket).unwrap();
    let app = std::thread::spawn(move || {
        let mut s = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&mut s).read_line(&mut line).unwrap();
        assert!(status::is_status_request(&line));
        let report = StatusReport {
            version: "0.1.0".into(),
            accounts: vec![
                AccountStatus { id: "acct-1".into(), provider: "gmail".into(), state: "up to date".into(), last_sync: Some("2026-12-11T03:00:00Z".into()) },
                AccountStatus { id: "acct-2".into(), provider: "gmail".into(), state: "auth expired".into(), last_sync: None },
            ],
        };
        s.write_all(status::response_line(&report).as_bytes()).unwrap();
    });
    let (ok, out) = doctor(dir.path(), &socket);
    app.join().unwrap();
    assert!(ok, "{out}");
    assert!(out.lines().any(|l| l.starts_with("gpui 0.3.")), "{out}");
    let accounts: Vec<_> = out.lines().filter(|l| l.starts_with("account ")).collect();
    assert_eq!(accounts, [
        "account acct-1 [gmail]: up to date (last sync 2026-12-11T03:00:00Z)",
        "account acct-2 [gmail]: auth expired (last sync never)",
    ]);
    assert!(out.contains("(3.0 MB)"), "{out}");
    assert!(out.contains("answering"), "{out}");
}

#[test]
fn plt_23_doctor_exits_0_when_fini_is_not_running() {
    let dir = tempfile::Builder::new().prefix("rd").tempdir_in(if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() }).unwrap();
    let (ok, out) = doctor(dir.path(), &dir.path().join("mcp.sock"));
    assert!(ok, "{out}");
    assert!(out.lines().any(|l| l.starts_with("gpui 0.3.")), "{out}");
    assert!(out.contains("not answering"), "{out}");
    assert!(out.contains("(absent)"), "{out}");
}

/// A socket that accepts but never answers must not hang `fini doctor` (REQ-PLT-23's
/// "exits 0"): doctor gives up after its read timeout and reports "not answering".
#[cfg(target_os = "macos")]
#[test]
fn plt_23_doctor_exits_0_when_the_app_never_answers() {
    let dir = tempfile::Builder::new().prefix("rd").tempdir_in(if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() }).unwrap();
    let socket = dir.path().join("mcp.sock");
    let platform = fini_platform::host();
    let listener = fini_mcp::listen(platform.as_ref(), &socket).unwrap();
    // The app holds the connection until doctor is done, or for 30 s: a doctor
    // that waits for it fails here and does not hang.
    let most = std::time::Duration::from_secs(30);
    let (done, wait) = std::sync::mpsc::channel();
    let (tell, gave_up) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let s = listener.accept().unwrap();
        let first = wait.recv_timeout(most).is_ok();
        drop(s);
        let _ = tell.send(first);
    });
    let (ok, out) = doctor(dir.path(), &socket);
    let _ = done.send(());
    assert!(ok, "{out}");
    assert!(out.contains("not answering"), "{out}");
    assert_eq!(gave_up.recv_timeout(most), Ok(true), "doctor connects, and gives up by itself");
}
