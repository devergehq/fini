# S1 — HTML rendering: Blitz vs WKWebView

Spike for REQ-RDR-05 (`04-reading-rendering.md` "Week-one spike plan", 16-roadmap S1).
Worker: build-mime-render (session 52827da1), 2026-12-11.

## Status: provisional decision, the evidence is incomplete

**Provisional choice: Blitz** (`blitz-dom`/`blitz-html`/`blitz-paint` 0.3.0-beta.7, rasterised on the CPU by
`anyrender_vello_cpu` 0.20). **Option C** (`fini_render::simplified`) is the built-in fallback.
The implementation is in `fini-render` behind the `HtmlEngine` / `RenderedBody` traits
(`crates/fini-render/src/render.rs`). Swapping engines does not change the reader pipeline
(`reader.rs`).

This is **not** a completed spike under the decision rule. Two inputs need Patrick, and a worker
session cannot produce them:

1. **The 20-message corpus.** It must come from Patrick's real accounts. No corpus was exported, and
   no messages were invented to stand in for it.
2. **Blind fidelity scoring against Apple Mail.** It needs a human scorer looking at screenshots side
   by side.

So the fidelity bar (a **hard** bar, ≥ 34/40 with no 0 on the critical messages) is **unmeasured**.
REQ-RDR-05 stays open until it is scored. The `spike-webview` harness was not built (see "WebView" below).

## What was measured

Machine: Apple M2 Ultra. The spec names an M1, so the open-time bar has to be re-measured there.
Rust 1.100.1.

| Criterion | Blitz result | Bar | Status |
|---|---|---|---|
| Builds in the workspace | Builds and links beside GPUI 0.3 (`cargo build --workspace`). | — | ok |
| Fidelity | Not scored; needs the corpus and a scorer. | ≥ 34/40 | **open (hard)** |
| Overlay | By construction: the body is a bitmap drawn as a GPUI image, with no native view above or below GPUI. | palette whole, no flash | pass by design, needs a 120 Hz recording in fini-app |
| Keys | By construction: there is no web view to take first responder, so keys always reach GPUI. | 5 keys, first press | pass by design, needs a fini-app UI test (REQ-RDR-06) |
| Text selection | Built over Blitz's text layout (`fini_render::select`, REQ-RDR-37, D184); rectangles match the painted ink (tests `rdr_37_*`). | works, ⌘C copies | pass |
| Accessibility | `RenderedBody::text()` returns the body in document order (test `rdr_28_body_text_in_document_order`). Exposing it to VoiceOver is GPUI/fini-app work. | text in reading order | **open (hard)**, the logic is there |
| Thread scroll | Not measured; needs the reader view. A bitmap card cannot draw outside its GPUI bounds. | no pixel outside pane | pass by design, unmeasured |
| Script isolation | N/A for Blitz: it has no JS engine, and the sanitiser strips scripts anyway (`rdr_04`). | — | n/a |
| Open time | 246 KB, 2000-row invoice table, release build: layout 277 ms, full paint 280 ms; viewport paint (800×1200) about 3 ms. Small messages: under 20 ms. | ≤ 150 ms p95 for ≤ 1 MB | **likely miss (waivable)** |
| Memory | Not measured. | ≤ 150 MB growth | open (waivable) |
| Windows | Not measured. Blitz and vello_cpu are pure Rust with no macOS-only code. | builds | open (waivable) |

The open-time figure comes from a scratch probe (`Document` → `resolve` → `paint_scene` →
`render_to_buffer`). It is a worst-case table, not a corpus p95. The 1 MB corpus message will probably
exceed 150 ms in layout alone. Follow-ups that would bring it under the bar:

- lay out once and paint only the visible viewport (`RenderedBody::paint(y, h)` already paints a slice);
- cache the laid-out document per message for the session;
- start layout during sync for messages likely to be opened;
- fall back to Option C past a size threshold.

REQ-RDR-09 still applies to the shipped build and is **not** claimed in M1.md.

## Pipeline as built (identical for any engine)

1. `fini_mime::ParsedMessage` gives the HTML and inline parts.
2. `sanitize::sanitize`: an rcdom walk followed by an ammonia allow-list.
   - Strips scripts, frames, forms, embeds, event attributes, `javascript:`, SVG `data:` and `<base>`/`<meta>`.
   - Rewrites every remote URL to `fini-blocked:N` and every `cid:` to `fini-cid:`.
   - Collects every REQ-SEC-08 resource with its declared size and hidden flag.
   - Marks the quote roots.
3. `remote::decide`: the allow list plus the tracker rule. Allowed resources are fetched by `fetch::HttpFetcher` (ureq: no cookies, no Referer, generic UA) and handed to the engine as bytes through `net::LocalNet`, which refuses any other URL.
4. `darkmode::plan`: the three cases plus the Original/Adapted toggle.
5. `HtmlEngine::render` with a 2 s deadline. On error or timeout the reader falls back to `simplified::SimplifiedDoc` with the "simplified view" chip.

## WebView

Not built. Rule 1 picks Blitz whenever Blitz meets every hard bar (D10 tie-break), and Blitz meets
overlay, keys and thread scroll by construction. A WebView harness is therefore only worth building if
Blitz fails fidelity or text selection. If the corpus scoring shows that, build `spike-webview` per 04
and re-decide. REQ-RDR-30 and REQ-RDR-31 apply only if WebView is chosen.

## What remains for REQ-RDR-05

- [ ] Patrick exports the 20-message corpus as `.eml` (list in 04).
- [ ] Render each message through `fini-render` and screenshot it beside Apple Mail; blind-score 0–2.
- [ ] Measure open-time p95 and memory on an M1 with the corpus.
- [x] Text selection over the Blitz layout in the reader view (D184).
- [ ] VoiceOver exposure of `RenderedBody::text()` in fini-app.
- [ ] Record the final decision and screenshots here.
