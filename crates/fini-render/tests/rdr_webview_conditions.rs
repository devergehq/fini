//! REQ-RDR-30 and REQ-RDR-31 are conditional on the WebView renderer being chosen (D121).
//! This test proves the condition does not hold in this build: the selected renderer is
//! not WebView, and no WebView crate is linked into the reader (`fini-render` and every
//! crate it depends on). The Settings signature editor's WKWebView (D175) lives in
//! `fini-platform`, outside the reader, and is not the reader's WebView path.

use fini_render::{Renderer, SELECTED_RENDERER};
use std::collections::{HashMap, HashSet};

/// `Cargo.lock` as package name -> dependency names.
fn graph(lock: &str) -> HashMap<String, Vec<String>> {
    let mut g: HashMap<String, Vec<String>> = HashMap::new();
    for pkg in lock.split("[[package]]").skip(1) {
        let mut name = None;
        let mut deps = vec![];
        let mut in_deps = false;
        for l in pkg.lines() {
            let l = l.trim();
            if let Some(n) = l.strip_prefix("name = ") {
                name = Some(n.trim_matches('"').to_string());
            } else if l.starts_with("dependencies = [") {
                in_deps = true;
            } else if in_deps && l == "]" {
                in_deps = false;
            } else if in_deps {
                // `"name"` or `"name version"` or `"name version (source)"`
                if let Some(d) = l.trim_matches(',').trim_matches('"').split(' ').next() {
                    deps.push(d.trim_matches('"').to_string());
                }
            }
        }
        if let Some(n) = name {
            g.entry(n).or_default().extend(deps);
        }
    }
    g
}

fn is_webview(name: &str) -> bool {
    // WebKit bindings end in "-web-kit"; wry, webkit2gtk and webview2-com are the other WebView crates.
    name == "wry" || name.ends_with("-web-kit") || name == "webkit2gtk" || name == "webview2-com"
}

#[test]
fn rdr_30_rdr_31_webview_conditions_do_not_hold_blitz_selected_and_no_webview_linked() {
    assert_ne!(SELECTED_RENDERER, Renderer::WebView, "WebView chosen: RDR-30/31 now need real tests");
    let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
        .expect("workspace Cargo.lock");
    let g = graph(&lock);
    assert!(g.contains_key("fini-render") && g.contains_key("blitz-dom"), "Cargo.lock parsed");
    let mut seen = HashSet::new();
    let mut todo = vec!["fini-render".to_string()];
    while let Some(n) = todo.pop() {
        if !seen.insert(n.clone()) {
            continue;
        }
        assert!(!is_webview(&n), "{n} is linked into the reader although RDR-30/31's WebView path is not selected");
        todo.extend(g.get(&n).cloned().unwrap_or_default());
    }
    assert!(seen.contains("blitz-dom"), "the walk reached the reader's own renderer");
}

#[test]
fn rdr_30_rdr_31_the_guard_sees_a_webview_crate() {
    let lock = "[[package]]\nname = \"fini-render\"\ndependencies = [\n \"wry\",\n]\n\n[[package]]\nname = \"wry\"\n";
    let g = graph(lock);
    assert_eq!(g["fini-render"], vec!["wry".to_string()]);
    assert!(is_webview("wry") && is_webview("some-web-kit") && !is_webview("blitz-dom"));
}
