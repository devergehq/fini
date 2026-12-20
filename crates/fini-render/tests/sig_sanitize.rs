//! The signature policy (05 D3, D175): the reader's allow-list, with a
//! signature's images keeping their address.

use fini_render::sanitize::sanitize_signature;

#[test]
fn cmp_14_signature_policy_keeps_logo_url_and_styling() {
    let gmail = r##"<div dir="ltr"><table cellpadding="0" style="border-collapse:collapse"><tr><td><img src="https://lh3.googleusercontent.com/logo.png" width="96" height="32" alt="Deverge"></td><td><font face="georgia, serif" size="4" color="#1155cc"><b>Patrick</b></font><br><span style="background-color:#fff2cc;font-size:small">Director</span><div align="center"><a href="https://deverge.example/">deverge.example</a> · <u>u</u></div></td></tr></table></div>"##;
    let s = sanitize_signature(gmail);
    assert!(s.contains(r##"src="https://lh3.googleusercontent.com/logo.png""##), "{s}");
    for keep in [r##"width="96""##, r##"height="32""##, r##"face="georgia, serif""##, r##"size="4""##, r##"color="#1155cc""##, "background-color:#fff2cc", r##"align="center""##, r##"href="https://deverge.example/""##, "<b>", "<u>", "<table"] {
        assert!(s.contains(keep), "{keep} missing from {s}");
    }
    assert_eq!(sanitize_signature(&s), s, "idempotent");
}

#[test]
fn cmp_14_signature_policy_strips_scripts_handlers_and_js_urls() {
    let bad = r##"<div onclick="steal()">Hi<script>alert(1)</script><img src="x" onerror="alert(2)"><img src="javascript:alert(3)"><a href="javascript:alert(4)">l</a><a href="data:text/html,x">d</a><iframe src="https://evil.example"></iframe><style>body{display:none}</style><span style="background:url(https://t.example/p.gif)">t</span><form><input value=1></form><svg><script>1</script></svg><img src="data:image/svg+xml;base64,PHN2Zz4=">"##;
    let s = sanitize_signature(bad);
    for gone in ["onclick", "<script", "alert", "onerror", "javascript:", "data:text", "<iframe", "<style", "display:none", "t.example", "<form", "<input", "<svg", "svg+xml"] {
        assert!(!s.contains(gone), "{gone} survived: {s}");
    }
    assert!(s.contains("Hi"), "{s}");
}

#[test]
fn cmp_14_signature_policy_keeps_local_and_inline_images() {
    let s = sanitize_signature(r##"<img src="fini-sig:ab12.png" width="64"><img src="cid:logo@x"><img src="data:image/png;base64,iVBORw0KGgo=">"##);
    assert!(s.contains(r##"src="fini-sig:ab12.png""##), "{s}");
    assert!(s.contains(r##"src="cid:logo@x""##), "{s}");
    assert!(s.contains("data:image/png;base64,iVBORw0KGgo="), "{s}");
}
