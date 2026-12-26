//! The packaging files under `resources/` and `crates/fini-sendd/packaging/`, and the bundle
//! script, agree with the identifiers in `fini_platform::identity` (REQ-PLT-10, REQ-PLT-13,
//! REQ-PLT-27). Signing itself needs Developer ID and is manual (docs/milestones/manual).

use fini_platform::identity;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The value right after `<key>key</key>`: a `<string>`, or `true`/`false`.
fn value(plist: &str, key: &str) -> String {
    let rest = &plist[plist.find(&format!("<key>{key}</key>")).unwrap_or_else(|| panic!("no key {key}"))..];
    let rest = &rest[rest.find("</key>").unwrap() + 6..];
    let rest = rest.trim_start();
    if let Some(s) = rest.strip_prefix("<string>") {
        return s[..s.find("</string>").unwrap()].to_string();
    }
    if rest.starts_with("<true/>") {
        return "true".into();
    }
    if rest.starts_with("<false/>") {
        return "false".into();
    }
    if let Some(a) = rest.strip_prefix("<array>") {
        return a[..a.find("</array>").unwrap()].trim().to_string();
    }
    panic!("{key}: unsupported value {}", &rest[..rest.len().min(40)]);
}

#[test]
fn plt_13_app_info_plist_names_fini_and_its_bundle_id() {
    let p = read("resources/Info.plist");
    assert_eq!(value(&p, "CFBundleIdentifier"), identity::BUNDLE_ID);
    assert_eq!(value(&p, "CFBundleExecutable"), "Fini");
    assert_eq!(value(&p, "CFBundleName"), "Fini");
    assert_eq!(value(&p, "CFBundleIconFile"), "Fini");
    assert!(root().join("resources/Fini.icns").is_file());
}

#[test]
fn plt_10_app_info_plist_declares_mailto() {
    let p = read("resources/Info.plist");
    assert!(value(&p, "CFBundleURLTypes").contains("<string>mailto</string>"));
}

#[test]
fn att_quarantine_flag_is_enabled_in_info_plist() {
    assert_eq!(value(&read("resources/Info.plist"), "LSFileQuarantineEnabled"), "true");
}

#[test]
fn plt_27_app_and_helper_entitlements_declare_the_same_keychain_group() {
    let group = format!("<string>$(TeamIdentifierPrefix){}</string>", identity::KEYCHAIN_GROUP_SUFFIX);
    let app = read("resources/Fini.entitlements");
    let helper = read("crates/fini-sendd/packaging/FiniSendHelper.entitlements");
    assert_eq!(value(&app, "keychain-access-groups"), group);
    assert_eq!(value(&helper, "keychain-access-groups"), group);
    assert_eq!(value(&app, "com.apple.application-identifier"), format!("$(TeamIdentifierPrefix){}", identity::BUNDLE_ID));
    assert_eq!(
        value(&helper, "com.apple.application-identifier"),
        format!("$(TeamIdentifierPrefix){}", identity::SEND_HELPER_BUNDLE_ID)
    );
}

#[test]
fn plt_13_bundle_script_lays_out_the_paths_identity_expects() {
    let s = read("scripts/bundle-mac.sh");
    // The helper binary lands where the launch agent's BundleProgram points.
    let program = identity::SEND_AGENT_BUNDLE_PROGRAM.strip_prefix("Contents/").unwrap();
    let (helper_app, bin) = program.split_once("/Contents/MacOS/").unwrap();
    assert!(s.contains(&format!("HELPER=\"$C/{helper_app}\"")), "helper bundle path");
    assert!(s.contains(&format!("\"$HELPER/Contents/MacOS/{bin}\"")), "helper binary path");
    assert!(s.contains(&format!("\"$PKG/{}\" \"$C/Library/LaunchAgents/\"", identity::SEND_AGENT_PLIST)));
    // MacOS/Fini and MacOS/fini are one file on a case-insensitive volume, so the CLI
    // must live elsewhere.
    assert!(s.contains("\"$C/MacOS/Fini\""));
    assert!(s.contains("\"$C/Helpers/fini\""));
    assert!(!s.contains("\"$C/MacOS/fini\""));
}

/// The jobs of the release workflow: name, and its lines without comments.
fn release_jobs() -> Vec<(String, String)> {
    let yml = read(".github/workflows/release.yml");
    let jobs = yml.split_once("\njobs:\n").expect("jobs").1;
    let mut out: Vec<(String, String)> = vec![];
    for line in jobs.lines().filter(|l| !l.trim_start().starts_with('#')) {
        match line.strip_prefix("  ").and_then(|l| l.strip_suffix(':')) {
            Some(name) if !name.starts_with(' ') => out.push((name.to_string(), String::new())),
            _ => {
                if let Some((_, body)) = out.last_mut() {
                    body.push_str(line);
                    body.push('\n');
                }
            }
        }
    }
    out
}

/// REQ-PLT-13: one job compiles, another signs, and each has only what it needs.
#[test]
fn plt_13_release_jobs_each_have_only_what_they_need() {
    let jobs = release_jobs();
    let compiles = |b: &str| ["cargo ", "rustup", "bundle-mac.sh"].iter().any(|t| b.contains(t));
    let building: Vec<&str> = jobs.iter().filter(|(_, b)| compiles(b)).map(|(n, _)| n.as_str()).collect();
    assert_eq!(building, ["build"], "one job compiles");
    for (name, body) in &jobs {
        let secrets = body.contains("secrets.") || body.contains("secrets[") || body.contains("toJSON(secrets");
        assert_eq!(secrets, body.contains("\n    environment: release\n"), "{name}: secrets come with the release environment, and only there");
        assert!(!(secrets && compiles(body)), "{name}: one job compiles, another signs");
        assert_eq!(body.contains("contents: write"), name == "sign", "{name}: only the job that publishes writes to releases");
    }
    let sign = &jobs.iter().find(|(n, _)| n == "sign").expect("sign job").1;
    assert!(sign.contains("needs.build.outputs.sum"), "the signing job checks what it was handed");
}

/// Every action is a full commit, and releases are built from scratch.
#[test]
fn plt_13_release_actions_are_pinned_and_nothing_is_cached() {
    let yml = read(".github/workflows/release.yml");
    let uses: Vec<&str> = yml.lines().filter_map(|l| l.split_once("uses: ")).map(|(_, a)| a.split_whitespace().next().unwrap_or("")).collect();
    assert!(!uses.is_empty());
    for a in uses {
        let at = a.split_once('@').map(|(_, r)| r).unwrap_or("");
        assert!(at.len() == 40 && at.bytes().all(|b| b.is_ascii_hexdigit()), "{a}");
        assert!(!a.contains("cache"), "{a}");
    }
}

/// The signing job takes Fini.app exactly as the build job wrapped it, or stops.
#[cfg(target_os = "macos")]
#[test]
fn plt_13_the_app_goes_from_the_build_job_to_the_signing_job_whole() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::Path;
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    // As release.yml wraps it: --keepParent names the folder in the zip.
    let wrap = |src: &Path, zip: &Path, keep: bool| {
        let mut c = Command::new("ditto");
        c.args(["-c", "-k", "--sequesterRsrc"]);
        if keep {
            c.arg("--keepParent");
        }
        assert!(c.arg(src).arg(zip).status().unwrap().success());
        let out = Command::new("shasum").args(["-a", "256"]).arg(zip).output().unwrap();
        String::from_utf8(out.stdout).unwrap()[..64].to_string()
    };
    let unwrap = |zip: &Path, sum: &str, to: &str| -> Result<(), String> {
        let o = Command::new("bash").arg(root().join("scripts/unwrap-app.sh")).arg(zip).arg(sum).arg(dir.path().join(to)).output().unwrap();
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stdout).into_owned()) }
    };
    let stage = dir.path().join("stage");
    let app = stage.join("Fini.app");
    let program = app.join("Contents/MacOS/Fini");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, "program").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let zip = dir.path().join("a.zip");
    let sum = wrap(&app, &zip, true);
    unwrap(&zip, &sum, "good").unwrap();
    let got = dir.path().join("good/Fini.app/Contents/MacOS/Fini");
    assert_eq!(std::fs::read(&got).unwrap(), b"program");
    assert_eq!(std::fs::metadata(&got).unwrap().permissions().mode() & 0o777, 0o755, "it can still be run");

    assert!(unwrap(&zip, &"0".repeat(64), "other").unwrap_err().contains("not the app"));
    assert!(unwrap(&zip, "", "none").unwrap_err().contains("no checksum"));

    let link = app.join("Contents/embedded.provisionprofile");
    symlink("/etc/hosts", &link).unwrap();
    let z = dir.path().join("b.zip");
    let sum = wrap(&app, &z, true);
    assert!(unwrap(&z, &sum, "link").unwrap_err().contains("no file or folder"));
    std::fs::remove_file(&link).unwrap();

    std::fs::write(stage.join("extra"), "x").unwrap();
    let z = dir.path().join("c.zip");
    let sum = wrap(&stage, &z, false);
    assert!(unwrap(&z, &sum, "extra").unwrap_err().contains("alone"));
}
