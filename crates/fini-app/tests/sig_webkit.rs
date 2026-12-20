//! The signature editor in a real WKWebView (05 D3, D175, REQ-CMP-16).
//!
//! WebKit runs on the main thread, which libtest's harness never gives a
//! test, so this binary has its own `main` (`harness = false`) and prints
//! libtest's lines (`test <name> ... ok`). It drives the editor page as a
//! person would — toolbar clicks, ⌘-keys through WebKit, paste and drop
//! events — through Fini's own editor model (`SigEditor`), and checks the
//! page's HTML. No network: the page may not load `https:` images, and the
//! only image is a local fixture served as `fini-sig:`. It also writes the
//! editor's snapshots for the PR (fixture data only).
//!
//! macOS only; elsewhere it runs nothing.

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod mac {
    use fini_app::compose::sig_images::SigImages;
    use fini_app::theme::{Appearance, Theme};
    use fini_app::views::settings::sig_editor::{self, EditorHost, SigEditor};
    use fini_platform::webedit::{self, WebEditor};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    const LOGO: &[u8] = include_bytes!("fixtures/signature-logo.png");

    struct Host(Rc<WebEditor>);
    impl EditorHost for Host {
        fn view(&self) -> Option<NonNull<std::ffi::c_void>> {
            NonNull::new(self.0.view_ptr())
        }
        fn eval(&self, js: &str) {
            self.0.eval(js, None);
        }
        fn paste(&self) {
            self.0.paste();
        }
        fn edit_action(&self, s: &str) {
            self.0.edit_action(s);
        }
    }

    struct Page {
        web: Rc<WebEditor>,
        ed: RefCell<SigEditor>,
        logo: String,
    }

    impl Page {
        fn open(dark: bool, html: &str) -> Page {
            let dir = std::env::temp_dir().join(format!("fini-sig-webkit-{}-{}", std::process::id(), if dark { "dark" } else { "light" }));
            std::fs::remove_dir_all(&dir).ok();
            let images = SigImages::new(dir.join("signature-images"));
            let logo = images.put(LOGO).unwrap();
            let made: Rc<RefCell<Option<Rc<WebEditor>>>> = Rc::default();
            let m2 = made.clone();
            sig_editor::set_host_factory(Some(Rc::new(move |page: &str, dir: PathBuf, on: Box<dyn Fn(String)>| {
                let w = Rc::new(WebEditor::new(page, dir, 760.0, sig_editor::HEIGHT as f64, on)?);
                *m2.borrow_mut() = Some(w.clone());
                Some(Rc::new(Host(w)) as Rc<dyn EditorHost>)
            })));
            let t = Theme { appearance: if dark { Appearance::Dark } else { Appearance::Light }, ..Theme::default() };
            let html = html.replace("{LOGO}", &logo);
            let ed = SigEditor::open("deverge", "patrick@deverge.example", &html, images, &t, Rc::new(|| {}));
            let web = made.borrow().clone().expect("a WKWebView");
            web.set_dark(dark);
            webedit::host_offscreen(&web);
            let p = Page { web, ed: RefCell::new(ed), logo };
            assert!(p.until(Duration::from_secs(20), |p| p.ed.borrow().ready), "page ready");
            p.settle();
            p
        }

        /// Pump the run loop, handling the page's messages, until `f` holds.
        fn until(&self, limit: Duration, f: impl Fn(&Page) -> bool) -> bool {
            let start = Instant::now();
            loop {
                let picks = self.ed.borrow_mut().drain();
                for id in picks {
                    let path = sig_editor::image_picker().and_then(|p| p());
                    self.ed.borrow_mut().picked(&id, path);
                }
                if f(self) {
                    return true;
                }
                if start.elapsed() > limit {
                    return false;
                }
                webedit::pump(0.02);
            }
        }

        fn settle(&self) {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(150) {
                self.ed.borrow_mut().drain();
                webedit::pump(0.02);
            }
        }

        /// Run script and wait for its (string) result.
        fn js(&self, src: &str) -> String {
            let out: Rc<RefCell<Option<Option<String>>>> = Rc::default();
            let o2 = out.clone();
            self.web.eval(&format!("String((function(){{ {src} }})())"), Some(Box::new(move |r| *o2.borrow_mut() = Some(r))));
            assert!(self.until(Duration::from_secs(10), |_| out.borrow().is_some()), "script answered: {src}");
            let r = out.borrow().clone().flatten().unwrap_or_default();
            r
        }

        fn html(&self) -> String {
            self.settle();
            self.js("return fini.html()")
        }

        fn load(&self, html: &str) {
            let html = html.replace("{LOGO}", &self.logo);
            self.js(&format!("fini.load({}); return ''", sig_editor::js_string(&html)));
        }

        fn select(&self, text: &str) {
            assert_eq!(self.js(&format!("return fini.selectText({})", sig_editor::js_string(text))), "true", "selected {text}");
        }

        /// A toolbar or menu click, as the mouse makes it.
        fn click(&self, selector: &str) {
            assert_eq!(self.js(&format!("return fini.click({})", sig_editor::js_string(selector))), "true", "clicked {selector}");
            self.settle();
        }

        fn open_pop(&self, id: &str) {
            assert_eq!(self.js(&format!("return fini.openPop({})", sig_editor::js_string(id))), "true", "{id} opened");
        }

        fn stored(&self) -> String {
            self.settle();
            self.ed.borrow_mut().stored_html()
        }

        fn snapshot(&self, path: &std::path::Path) {
            let out: Rc<RefCell<Option<Option<Vec<u8>>>>> = Rc::default();
            let o2 = out.clone();
            self.web.snapshot_png(Box::new(move |png| *o2.borrow_mut() = Some(png)));
            assert!(self.until(Duration::from_secs(10), |_| out.borrow().is_some()), "snapshot taken");
            let png = out.borrow().clone().flatten().expect("snapshot bytes");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, png).unwrap();
        }
    }

    type Case = (&'static str, fn(&Page));

    const CASES: &[Case] = &[
        ("cmp_16_webkit_editor_is_wysiwyg_not_source", |p| {
            p.load("<div><b>Pat</b></div>");
            assert_eq!(p.js("return document.getElementById('editor').isContentEditable"), "true");
            assert_eq!(p.js("return document.querySelectorAll('textarea').length"), "0", "no markup source field");
            assert_eq!(p.js("return document.querySelector('#editor b').textContent"), "Pat", "formatting shown, not tags");
        }),
        ("cmp_16_webkit_toolbar_sets_gmail_font_families", |p| {
            let fonts = [
                ("Sans Serif", "arial, sans-serif"),
                ("Serif", "\"times new roman\", serif"),
                ("Fixed width", "monospace, monospace"),
                ("Wide", "\"arial black\", sans-serif"),
                ("Narrow", "\"arial narrow\", sans-serif"),
                ("Comic Sans", "\"comic sans ms\", sans-serif"),
                ("Garamond", "garamond, \"times new roman\", serif"),
                ("Georgia", "georgia, serif"),
                ("Tahoma", "tahoma, sans-serif"),
                ("Trebuchet", "\"trebuchet ms\", sans-serif"),
                ("Verdana", "verdana, sans-serif"),
            ];
            for (name, family) in fonts {
                // From text in another font (Sans Serif is the editor's own,
                // so on plain text it changes nothing, as in Gmail).
                let other = if name == "Verdana" { "tahoma, sans-serif" } else { "verdana, sans-serif" };
                p.load(&format!("<div><font face=\"{other}\">Patrick</font></div>"));
                p.select("Patrick");
                p.open_pop("fontpop");
                p.click(&format!("#fontpop [data-arg={}]", serde_json::to_string(family).unwrap()));
                let h = p.html();
                // WebKit writes multi-word families unquoted, as CSS allows.
                let bare = h.replace("&quot;", "");
                let face = family.replace('"', "");
                let back_to_default = name == "Sans Serif" && !h.contains("face=");
                assert!((bare.contains(&format!("face=\"{face}\"")) || back_to_default) && !h.contains(other), "{name}: {h}");
                p.select("Patrick");
                assert_eq!(p.js("return fini.fontName()"), name, "toolbar shows {name}");
            }
        }),
        ("cmp_16_webkit_toolbar_sets_size_small_normal_large_huge", |p| {
            for (k, size) in [("small", "1"), ("large", "4"), ("huge", "6")] {
                p.load("<div>Patrick</div>");
                p.select("Patrick");
                p.open_pop("sizepop");
                p.click(&format!("#sizepop [data-arg=\"{k}\"]"));
                let h = p.html();
                assert!(h.contains(&format!("size=\"{size}\"")), "{k}: {h}");
            }
            p.select("Patrick");
            p.open_pop("sizepop");
            p.click("#sizepop [data-arg=\"normal\"]");
            let h = p.html();
            assert!(!h.contains("size="), "normal has no size: {h}");
        }),
        ("cmp_16_webkit_toolbar_bold_italic_underline", |p| {
            for (cmd, tag) in [("bold", "<b>"), ("italic", "<i>"), ("underline", "<u>")] {
                p.load("<div>Patrick</div>");
                p.select("Patrick");
                p.click(&format!("#bar [data-cmd=\"{cmd}\"]"));
                let h = p.html();
                assert!(h.contains(&format!("{tag}Patrick")), "{cmd}: {h}");
                assert_eq!(p.js(&format!("return fini.state('{cmd}')")), "true", "{cmd} shown on");
            }
        }),
        ("cmp_16_webkit_toolbar_text_and_highlight_colour", |p| {
            p.load("<div>Patrick</div>");
            p.select("Patrick");
            p.open_pop("colourpop");
            p.click("#fggrid [data-arg=\"#cc0000\"]");
            let h = p.html();
            assert!(h.contains("color=\"#cc0000\""), "text colour: {h}");
            p.select("Patrick");
            p.open_pop("colourpop");
            p.click("#bggrid [data-arg=\"#fff2cc\"]");
            let h = p.html();
            assert!(h.contains("background-color: rgb(255, 242, 204)"), "highlight: {h}");
        }),
        ("cmp_16_webkit_toolbar_inserts_and_edits_links", |p| {
            p.load("<div>Visit our site</div>");
            p.select("our site");
            p.open_pop("linkpop");
            assert_eq!(p.js("return document.getElementById('linktext').value"), "our site", "the selection is the text");
            p.js("document.getElementById('linkurl').value = 'deverge.example'; return ''");
            p.click("#linkok");
            let h = p.html();
            assert!(h.contains("<a href=\"https://deverge.example\">our site</a>"), "inserted: {h}");
            // Edit: the caret in the link, a new address and text.
            p.select("site");
            p.open_pop("linkpop");
            assert_eq!(p.js("return document.getElementById('linkurl').value"), "https://deverge.example", "the link's address");
            p.js("document.getElementById('linkurl').value = 'accounts@deverge.example'; document.getElementById('linktext').value = 'email us'; return ''");
            p.click("#linkok");
            let h = p.html();
            assert!(h.contains("<a href=\"mailto:accounts@deverge.example\">email us</a>"), "edited: {h}");
            // And removed.
            p.select("email");
            p.open_pop("linkpop");
            p.click("#unlink");
            assert!(!p.html().contains("<a "), "unlinked");
            // A link at the caret with nothing selected inserts its text.
            p.load("<div>Call </div>");
            p.js("fini.caretAtEnd(); return ''");
            p.js("fini.cmd('link', {url: 'tel:+61400000000', text: '0400 000 000'}); return ''");
            assert!(p.html().contains("<a href=\"tel:+61400000000\">0400 000 000</a>"), "{}", p.html());
            // javascript: never becomes a link.
            p.select("Call");
            p.js("fini.cmd('link', {url: 'javascript:alert(1)', text: 'x'}); return ''");
            assert!(!p.html().contains("javascript"), "{}", p.html());
        }),
        ("cmp_16_webkit_toolbar_aligns_left_centre_right", |p| {
            for (k, css) in [("center", "text-align: center"), ("right", "text-align: right"), ("left", "text-align: left")] {
                p.load("<div>Patrick</div>");
                p.select("Patrick");
                p.open_pop("alignpop");
                p.click(&format!("#alignpop [data-arg=\"{k}\"]"));
                let h = p.html();
                assert!(h.contains(css) || (k == "left" && !h.contains("text-align")), "{k}: {h}");
            }
        }),
        ("cmp_16_webkit_toolbar_lists_indent_outdent", |p| {
            p.load("<div>One</div><div>Two</div>");
            p.js("fini.selectAll(); return ''");
            p.click("#bar [data-cmd=\"ol\"]");
            let h = p.html();
            assert!(h.contains("<ol><li>One") && h.contains("<li>Two") && h.contains("</ol>"), "numbered: {h}");
            p.js("fini.selectAll(); return ''");
            p.click("#bar [data-cmd=\"ul\"]");
            let h = p.html();
            assert!(h.contains("<ul><li>One") && h.contains("<li>Two") && h.contains("</ul>") && !h.contains("<ol>"), "bulleted: {h}");
            p.load("<div>Indented</div>");
            p.select("Indented");
            p.click("#bar [data-cmd=\"indent\"]");
            let h = p.html();
            assert!(h.contains("<blockquote") && h.contains("margin: 0 0 0 40px"), "indent: {h}");
            p.select("Indented");
            p.click("#bar [data-cmd=\"outdent\"]");
            assert!(!p.html().contains("blockquote"), "outdent: {}", p.html());
        }),
        ("cmp_16_webkit_toolbar_removes_formatting", |p| {
            p.load("<div><b><i><font face=\"georgia, serif\" color=\"#cc0000\">Patrick</font></i></b></div>");
            p.select("Patrick");
            p.click("#bar [data-cmd=\"clear\"]");
            let h = p.html();
            assert!(!h.contains("<b>") && !h.contains("<i>") && !h.contains("georgia") && !h.contains("#cc0000"), "{h}");
            assert!(h.contains("Patrick"));
        }),
        ("cmp_16_webkit_toolbar_undo_redo", |p| {
            p.load("<div>Patrick</div>");
            p.select("Patrick");
            p.click("#bar [data-cmd=\"bold\"]");
            assert!(p.html().contains("<b>Patrick</b>"));
            p.click("#bar [data-cmd=\"undo\"]");
            assert!(!p.html().contains("<b>"), "undone: {}", p.html());
            p.click("#bar [data-cmd=\"redo\"]");
            assert!(p.html().contains("<b>Patrick</b>"), "redone: {}", p.html());
        }),
        ("cmp_16_webkit_cmd_b_i_u_z_keys_through_webkit", |p| {
            // A real key equivalent offered to the WKWebView, as AppKit does.
            for (ch, code, tag) in [("b", 11u16, "<b>"), ("i", 34, "<i>"), ("u", 32, "<u>")] {
                p.load("<div>Patrick</div>");
                p.select("Patrick");
                p.web.key_equivalent(ch, code, false);
                p.settle();
                assert!(p.html().contains(&format!("{tag}Patrick")), "cmd-{ch}: {}", p.html());
            }
            p.web.key_equivalent("z", 6, false);
            p.settle();
            assert!(!p.html().contains("<u>"), "cmd-z undid: {}", p.html());
            p.web.key_equivalent("z", 6, true);
            p.settle();
            assert!(p.html().contains("<u>"), "shift-cmd-z redid: {}", p.html());
        }),
        ("cmp_16_webkit_pasted_rich_html_kept_after_sanitising", |p| {
            p.load("<div>Start </div>");
            p.js("fini.caretAtEnd(); return ''");
            p.js(r#"const dt = new DataTransfer();
                dt.setData('text/html', '<span style="color:#cc0000;font-family:georgia"><b>Pasted</b> <i>rich</i></span><script>window.pwned=1</script><img src="x" onerror="window.pwned=2"><a href="javascript:alert(1)">bad</a>');
                document.getElementById('editor').dispatchEvent(new ClipboardEvent('paste', {clipboardData: dt, bubbles: true, cancelable: true}));
                return ''"#);
            assert!(p.until(Duration::from_secs(5), |p| p.js("return document.querySelectorAll('[data-fini-pending]').length") == "0"), "filled");
            let h = p.html();
            assert!(h.contains("color:#cc0000") && h.contains("<b>Pasted</b>") && h.contains("<i>rich</i>"), "formatting kept: {h}");
            assert!(!h.contains("script") && !h.contains("onerror") && !h.contains("javascript"), "sanitised: {h}");
            assert_eq!(p.js("return String(window.pwned)"), "undefined", "nothing ran");
        }),
        ("cmp_16_webkit_paste_routes_through_paste_selector", |p| {
            // ⌘V reaches the page as Edit › Paste does (`paste:`): the page's own
            // paste handler runs (an empty pasteboard pastes nothing).
            p.load("<div>Here</div>");
            p.js("window.pasted = 0; document.getElementById('editor').addEventListener('paste', () => window.pasted++); fini.caretAtEnd(); return ''");
            p.web.paste();
            p.settle();
            assert_eq!(p.js("return String(window.pasted)"), "1", "paste event");
        }),
        ("cmp_16_webkit_image_by_url", |p| {
            p.load("<div>Logo: </div>");
            p.js("fini.caretAtEnd(); return ''");
            p.open_pop("imagepop");
            p.js(&format!("document.getElementById('imgurl').value = {}; return ''", sig_editor::js_string("https://cdn.deverge.example/logo.png")));
            p.click("#imgok");
            assert!(p.html().contains("<img src=\"https://cdn.deverge.example/logo.png\""), "remote URL kept (not loaded in tests): {}", p.html());
            // A stored image by its fini-sig: URL loads through Fini's scheme handler.
            p.load("<div></div>");
            p.js("fini.caretAtEnd(); return ''");
            p.js(&format!("fini.cmd('image-url', {}); return ''", sig_editor::js_string(&p.logo)));
            assert!(p.until(Duration::from_secs(5), |p| p.js("const i = document.querySelector('#editor img'); return i && i.naturalWidth") == "360"), "fini-sig image loaded");
        }),
        ("cmp_16_webkit_image_by_file_pick", |p| {
            let fixture = std::env::temp_dir().join(format!("fini-sig-webkit-pick-{}.png", std::process::id()));
            std::fs::write(&fixture, LOGO).unwrap();
            let f2 = fixture.clone();
            sig_editor::set_image_picker(Some(Rc::new(move || Some(f2.clone()))));
            p.load("<div>Logo </div>");
            p.js("fini.caretAtEnd(); return ''");
            p.open_pop("imagepop");
            p.click("#imgpick");
            assert!(p.until(Duration::from_secs(5), |p| p.js("return document.querySelectorAll('#editor img[src^=\"fini-sig:\"]').length") == "1"), "picked image inserted: {}", p.html());
            sig_editor::set_image_picker(None);
        }),
        ("cmp_16_webkit_image_by_paste_and_drop", |p| {
            let b64 = {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.encode(LOGO)
            };
            let file_js = format!("const b = Uint8Array.from(atob('{b64}'), c => c.charCodeAt(0)); const f = new File([b], 'logo.png', {{type: 'image/png'}}); const dt = new DataTransfer(); dt.items.add(f);");
            // Pasted image file.
            p.load("<div>A </div>");
            p.js("fini.caretAtEnd(); return ''");
            p.js(&format!("{file_js} document.getElementById('editor').dispatchEvent(new ClipboardEvent('paste', {{clipboardData: dt, bubbles: true, cancelable: true}})); return ''"));
            assert!(p.until(Duration::from_secs(5), |p| p.js("return document.querySelectorAll('#editor img[src^=\"fini-sig:\"]').length") == "1"), "pasted: {}", p.html());
            // Dropped image file.
            p.load("<div>B </div>");
            p.js(&format!("{file_js} const r = document.getElementById('editor').getBoundingClientRect(); document.dispatchEvent(new DragEvent('drop', {{dataTransfer: dt, clientX: r.left + 40, clientY: r.top + 12, bubbles: true, cancelable: true}})); return ''"));
            assert!(p.until(Duration::from_secs(5), |p| p.js("return document.querySelectorAll('#editor img[src^=\"fini-sig:\"]').length") == "1"), "dropped: {}", p.html());
            // Kept as a file, never as data.
            let stored = p.stored();
            assert!(stored.contains("fini-sig:") && !stored.contains("data:"), "{stored}");
        }),
        ("cmp_16_webkit_image_sizes_small_medium_large_original", |p| {
            p.load("<div><img src=\"{LOGO}\" alt=\"\"></div>");
            assert!(p.until(Duration::from_secs(5), |p| p.js("return document.querySelector('#editor img').naturalWidth") == "360"), "loaded");
            for (k, w, h) in [("small", "64", "17"), ("medium", "128", "34"), ("large", "256", "68"), ("original", "360", "96")] {
                p.js("fini.pickImage(0); return ''");
                assert_eq!(p.js("return String(document.getElementById('imgpop').classList.contains('open'))"), "true", "clicking an image offers its sizes");
                p.click(&format!("#imgpop [data-arg=\"{k}\"]"));
                let html = p.html();
                assert!(html.contains(&format!("width=\"{w}\"")) && html.contains(&format!("height=\"{h}\"")), "{k}: {html}");
            }
            assert!(!p.html().contains("picked"), "no editor class left in the HTML");
        }),
        ("cmp_16_webkit_saved_html_is_sanitised", |p| {
            p.load("<div><b>Pat</b></div>");
            p.js("document.getElementById('editor').insertAdjacentHTML('beforeend', '<img src=\"x\" onerror=\"window.pwned=3\"><a href=\"javascript:alert(1)\">j</a>'); document.getElementById('editor').dispatchEvent(new Event('input')); return ''");
            let stored = p.stored();
            assert!(stored.contains("<b>Pat</b>") && !stored.contains("onerror") && !stored.contains("javascript"), "{stored}");
            assert_eq!(p.js("return String(window.pwned)"), "undefined", "the page's CSP blocked the handler");
        }),
    ];

    /// The editor with a logo and a formatted signature, for the PR.
    fn snapshots(dark: bool) {
        let html = "<div><img src=\"{LOGO}\" width=\"180\" height=\"48\" alt=\"Deverge\"></div><div><font face=\"georgia, serif\" size=\"4\" color=\"#0b5394\"><b>Patrick D'Orival</b></font></div><div><i>Director</i>, Deverge Consulting</div><div><span style=\"background-color: rgb(255, 242, 204);\">Accounts · billing</span> · <a href=\"https://deverge.example\">deverge.example</a></div>";
        let p = Page::open(dark, html);
        assert!(p.until(Duration::from_secs(5), |p| p.js("return document.querySelector('#editor img').naturalWidth") == "360"), "logo loaded");
        let out = root().join("target/design-diff/shots");
        let mode = if dark { "dark" } else { "light" };
        // The editor's frame in Settings (from the pane's shot), inside its border.
        let frame = std::fs::read_to_string(out.join(format!("signatures-editor-{mode}.json"))).ok().and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok());
        if let Some(f) = frame {
            p.web.set_size(f["w"].as_f64().unwrap() - 2.0, f["h"].as_f64().unwrap() - 2.0);
            p.settle();
        }
        p.js("fini.caretAtEnd(); return ''");
        p.settle();
        p.snapshot(&out.join(format!("webkit-signature-editor-{mode}.png")));
        // Clicking the logo offers its sizes.
        p.js("fini.pickImage(0); return ''");
        p.settle();
        p.snapshot(&out.join(format!("webkit-signature-editor-sizes-{mode}.png")));
    }

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let filter: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
        if args.iter().any(|a| a == "--list") {
            for (n, _) in CASES {
                println!("{n}: test");
            }
            println!("cmp_16_webkit_editor_snapshots: test");
            return;
        }
        let wanted = |n: &str| filter.is_empty() || filter.iter().any(|f| n.contains(f.as_str()));
        let mut cases: Vec<&Case> = CASES.iter().filter(|(n, _)| wanted(n)).collect();
        let snap = wanted("cmp_16_webkit_editor_snapshots");
        let total = cases.len() + usize::from(snap);
        println!("\nrunning {total} tests");
        if total == 0 {
            println!("\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; {} filtered out; finished in 0.00s\n", CASES.len() + 1);
            return;
        }
        webedit::init_headless();
        sig_editor::set_remote_images(false);
        let started = Instant::now();
        let (mut ok, mut failed) = (0, vec![]);
        let page = Page::open(false, "");
        for (name, f) in cases.drain(..) {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&page)));
            match r {
                Ok(()) => {
                    println!("test {name} ... ok");
                    ok += 1;
                }
                Err(_) => {
                    println!("test {name} ... FAILED");
                    failed.push(*name);
                }
            }
        }
        if snap {
            let r = std::panic::catch_unwind(|| {
                snapshots(false);
                snapshots(true);
            });
            if r.is_ok() {
                println!("test cmp_16_webkit_editor_snapshots ... ok");
                ok += 1;
            } else {
                println!("test cmp_16_webkit_editor_snapshots ... FAILED");
                failed.push("cmp_16_webkit_editor_snapshots");
            }
        }
        let secs = started.elapsed().as_secs_f64();
        if failed.is_empty() {
            println!("\ntest result: ok. {ok} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in {secs:.2}s\n");
        } else {
            println!("\nfailures:\n");
            for f in &failed {
                println!("    {f}");
            }
            println!("\ntest result: FAILED. {ok} passed; {} failed; 0 ignored; 0 measured; 0 filtered out; finished in {secs:.2}s\n", failed.len());
            std::process::exit(101);
        }
    }
}
