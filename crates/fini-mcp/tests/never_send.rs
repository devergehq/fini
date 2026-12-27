//! The never-send crate graph (S5 spike; REQ-PLT-24, REQ-AGT-10, D32, D119).
//!
//! - `trybuild` compile-fail cases show fini-mcp cannot forge a `HumanCaller`, cannot call
//!   the gated `fini_core::send` with any caller it can make, cannot name `fini_send`, and
//!   cannot call a send method on a `dyn Provider`.
//! - `cargo tree` checks show fini-send is unreachable from fini-mcp and fini-agent and is
//!   depended on only by fini-app and fini-sendd; a source scan shows `SendProvider` is
//!   implemented only in fini-send. The checkers are also run on doctored inputs, to show they
//!   fail when the graph is broken.

use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn cargo_tree(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO"))
        .arg("tree")
        .args(args)
        .args(["-e", "normal", "--prefix", "none", "--offline"])
        .current_dir(workspace_root())
        .output()
        .expect("run cargo tree");
    assert!(out.status.success(), "cargo tree {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// Crate names in `cargo tree --prefix none` output.
fn crate_names(tree: &str) -> Vec<String> {
    tree.lines().filter_map(|l| l.split_whitespace().next()).map(str::to_string).collect()
}

/// Violations for "fini-send must not appear in this tree".
fn send_reachable(root: &str, tree: &str) -> Option<String> {
    crate_names(tree).iter().any(|n| n == "fini-send").then(|| format!("fini-send is reachable from {root}"))
}

/// Violations for "only fini-app and fini-sendd depend directly on fini-send", given
/// `cargo tree -i fini-send --depth 1` output.
fn unexpected_dependents(inverse_tree: &str) -> Vec<String> {
    crate_names(inverse_tree)
        .into_iter()
        .filter(|n| n.starts_with("fini-") && !matches!(n.as_str(), "fini-send" | "fini-app" | "fini-sendd"))
        .collect()
}

/// `impl … SendProvider for` in non-test source, outside fini-send.
fn send_provider_impls(crate_dirs: &[(String, PathBuf)]) -> Vec<String> {
    let mut hits = Vec::new();
    for (name, dir) in crate_dirs {
        if name == "fini-send" {
            continue;
        }
        for file in rust_files(&dir.join("src")) {
            let text = std::fs::read_to_string(&file).unwrap();
            // Unit-test modules are not linked into the crate's normal build.
            let normal = text.split("#[cfg(test)]").next().unwrap_or("");
            for line in normal.lines() {
                let l = line.trim_start();
                if l.starts_with("impl") && l.contains("SendProvider for") {
                    hits.push(format!("{name}: {}: {}", file.display(), l));
                }
            }
        }
    }
    hits
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(rust_files(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out
}

fn workspace_crates() -> Vec<(String, PathBuf)> {
    let dir = workspace_root().join("crates");
    let mut v: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("Cargo.toml").exists())
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), p))
        .collect();
    v.sort();
    v
}

#[test]
fn plt_24_agt_10_fini_send_unreachable_from_mcp_and_agent() {
    for root in ["fini-mcp", "fini-agent"] {
        let tree = cargo_tree(&["-p", root]);
        assert!(crate_names(&tree).contains(&root.to_string()), "sanity: {tree}");
        assert_eq!(send_reachable(root, &tree), None, "{tree}");
    }
}

#[test]
fn plt_24_fini_send_has_only_app_and_sendd_as_dependents() {
    let inverse = cargo_tree(&["--workspace", "-i", "fini-send", "--depth", "1"]);
    let names = crate_names(&inverse);
    assert!(names.contains(&"fini-app".to_string()) && names.contains(&"fini-sendd".to_string()), "{inverse}");
    assert_eq!(unexpected_dependents(&inverse), Vec::<String>::new(), "{inverse}");
}

#[test]
fn plt_24_agt_10_send_provider_implemented_only_in_fini_send() {
    let crates = workspace_crates();
    assert!(crates.iter().any(|(n, _)| n == "fini-gmail"), "sanity: crates found");
    assert_eq!(send_provider_impls(&crates), Vec::<String>::new());
    // fini-send itself does implement it, so the scan is looking at real code.
    let send = crates.into_iter().filter(|(n, _)| n == "fini-send").map(|(_, d)| ("x".to_string(), d)).collect::<Vec<_>>();
    assert!(!send_provider_impls(&send).is_empty());
}

#[test]
fn plt_24_checks_fail_when_the_graph_is_broken() {
    // fini-send added as a dependency of fini-sync, which fini-mcp reaches.
    let doctored = "fini-mcp v0.1.0\nfini-core v0.1.0\nfini-sync v0.1.0\nfini-send v0.1.0\n";
    assert!(send_reachable("fini-mcp", doctored).is_some());
    let inverse = "fini-send v0.1.0\nfini-app v0.1.0\nfini-sendd v0.1.0\nfini-sync v0.1.0\n";
    assert_eq!(unexpected_dependents(inverse), vec!["fini-sync".to_string()]);
    // An `impl SendProvider` in fini-gmail.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub struct G;\nimpl fini_core::SendProvider for G {}\n").unwrap();
    assert_eq!(send_provider_impls(&[("fini-gmail".into(), dir.path().to_path_buf())]).len(), 1);
}

/// No agent-facing crate names the calendar API at all, so there is no tool to
/// answer an invite, add an event or email an answer (REQ-ATT-23, REQ-ATT-41, D179).
#[test]
fn att_23_att_41_agent_crates_never_name_the_calendar() {
    let hits = |dir: &Path| -> Vec<PathBuf> {
        rust_files(&dir.join("src")).into_iter().filter(|f| std::fs::read_to_string(f).unwrap().contains("CalendarApi")).collect()
    };
    let crates = workspace_crates();
    let dir = |n: &str| crates.iter().find(|(c, _)| c == n).unwrap_or_else(|| panic!("no crate {n}")).1.clone();
    for n in ["fini-mcp", "fini-agent", "fini-cli"] {
        assert_eq!(hits(&dir(n)), Vec::<PathBuf>::new(), "{n}");
    }
    assert!(!hits(&dir("fini-provider")).is_empty(), "sanity: the scan finds the real trait");
}

#[test]
fn plt_24_agt_10_mcp_cannot_forge_or_call_send() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/compile_fail/*.rs");
}
