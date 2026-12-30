# 04 — Reading and rendering (RDR)

Covers the thread view, how HTML email is drawn inside a GPUI window, remote content, dark mode for mail that was never designed for it, the metadata panel, the raw source view, and how agent summaries sit next to a message without being mistaken for it.

## Context

Reading is where Fini earns trust. Patrick's mail is mostly machine mail: invoices, GitHub notifications, deploy failures, contracts, and marketing. Most of it is HTML built from nested tables and inline styles by an email service provider. It is written for Gmail's web view and Outlook's Word engine, not for a modern browser. Some of it is hostile: tracking pixels, phishing pages that imitate a bank, and hidden text aimed at an agent that will read the message later.

Three properties matter more than anything else here:

1. **Faithful enough.** An invoice must look like the invoice. A contract notice must show every line of its text. Pixel perfection is not the bar. "Nothing important is missing or misplaced" is.
2. **Safe by default.** No script runs, no remote request leaves the machine until Patrick allows it, and the message cannot pretend to be part of Fini's own UI.
3. **Keyboard-owned.** The reader must never take the keyboard away from Fini. `J`/`K`, `E`, `H` and the command palette must keep working while a message is on screen. This is the property that the obvious technical choice, an embedded WebView, puts at risk.

The developer's view is the fourth property, and the one no other client offers: the authentication results, the Received chain, the Message-ID and the labels sit one key (`H`) away from every message.

## The thread view

A thread is drawn as a vertical stack of message cards, oldest at the top. Which cards open expanded, and where focus lands, follows one rule:

- **No unread messages:** the newest message is expanded and focused; every earlier message is collapsed to a single line (sender, a snippet, date).
- **One or more unread messages:** every unread message is expanded, the newest message is expanded whether read or not, and focus goes to the **oldest unread** message, so reading starts where Patrick left off. Read messages other than the newest are collapsed. Quoted history inside a message ("On Tue, X wrote:" blocks, Gmail's `gmail_quote` div, Outlook's `divRplyFwdMsg`) is collapsed behind a "…" control, because in a thread the quoted text repeats the card above it.

Each card has a header (sender with account colour, recipients, date, labels as chips), the body, the attachment strip (see `06-attachments.md`), and, when an agent has produced one, a summary block above the body.

### Read state

Read state is Gmail's `UNREAD` label, so the Gmail iOS app agrees with Fini (VISION: no local-only triage state). The rule is set by the Settings control `inbox.mark_read` (`12-settings.md`: "When opened", "After 2 s in reader", "Manually"; default **When opened**):

- **When opened:** a message loses `UNREAD` when its card is expanded in the reader and the reader is showing that thread. Opening a thread therefore marks every expanded unread card read; collapsed cards keep their state.
- **After 2 s in reader:** the same, but only once the thread has stayed open in the reader for 2,000 ms continuously. Moving to another thread before then leaves `UNREAD` in place.
- **Manually:** opening never changes read state.

Marking read is a label change pushed to the provider like any other, but the automatic mark-read on opening is not recorded on the undo stack, so `U` or `Cmd-Z` right after Done undoes the Done (D127); `Shift-U` restores `UNREAD`. **Mark as unread** is `Shift-U` in the list and reader (`fini.toggle_read`, `09-keyboard-commands.md`; menu item Mark as Unread `⇧⌘U`, `11-menus.md`). On a thread it adds `UNREAD` to the newest message, which is what Gmail does, so the thread counts as unread in the sidebar (REQ-TRI-28) and the Dock badge (REQ-TRI-29). After marking unread, the thread is not re-marked read until it is opened again.

## HTML rendering: the problem

GPUI draws everything on the GPU through its own scene graph. It has no HTML engine. There are three ways to show HTML mail in a GPUI window, and each has a different failure mode.

### Option A — native WebView (WKWebView on macOS, WebView2 on Windows) via wry

[wry](https://docs.rs/crate/wry/latest/source/src/wkwebview/mod.rs) wraps the platform WebView. [gpui-component's WebView](https://longbridge.github.io/gpui-component/docs/components/webview) and the standalone [gpui-wry](https://docs.rs/crate/gpui-wry/0.5.0/source/README.md) crate place a wry WebView inside a GPUI element. On macOS the backend is WKWebView; on Windows it is WebView2.

Strengths: WebKit renders email HTML as well as Apple Mail does, because it is the same engine. Fidelity is solved on day one.

Problems, both documented by the crate authors:

- **It draws on top of everything.** The WebView is a native `NSView` placed above GPUI's Metal layer. The gpui-wry README states that the WebView renders on top of the GPUI window and covers any GPUI element behind its bounds, and recommends a separate window or popup layer as the workaround ([gpui-wry README](https://docs.rs/crate/gpui-wry/0.5.0/source/README.md)). The command palette, the shortcut overlay, toasts, and context menus that overlap the reading pane would be hidden behind the email. This is the same class of problem other frameworks with native views report ([Fuse forum](https://forums.fusetools.com/t/render-fuse-element-on-top-of-webview/6301), [Solar2D forum](https://forums.solar2d.com/t/error-z-order-native-newwebview/343831)).
- **It takes keyboard focus.** A click inside the WebView makes it first responder; from then on `J`, `K`, `E` go to WebKit, not to GPUI. gpui-component tracks a focus handle and calls `focus_parent()` when the user clicks outside the WebView ([gpui-component webview.rs](https://docs.rs/crate/gpui-component/0.5.1/source/src/webview.rs)); wry exposes `focus_parent` for the same purpose ([gpui-wry docs](https://docs.rs/gpui-wry/0.5.0/gpui_wry/struct.WebView.html)). That handles clicks outside. It does not handle keys pressed while the WebView already has focus.
- **Engine differs per platform.** WebKit on macOS, Chromium (WebView2) on Windows. Rendering differs slightly between them, which is acceptable for email.
- **Maturity.** gpui-wry is marked experimental ([lib.rs](https://lib.rs/crates/gpui-wry)).

Mitigations, to be proven in the spike:

- **Overlay problem — snapshot swap.** When any GPUI overlay opens over the reading pane, Fini calls `WKWebView.takeSnapshot`, paints the bitmap as a GPUI image at the same bounds, and hides the native view. When the overlay closes, the live view is shown again. The swap must complete within one frame budget so the user never sees a flash.
- **Overlay problem — reserve the pane.** Overlays that do not need to cover the message (toasts, the undo bar) are positioned outside the reading pane's rectangle.
- **Focus problem — keys back to Rust.** JavaScript is disabled for the email's own content, but Fini injects one trusted user script in an isolated content world (`WKContentWorld`) that listens for `keydown` and posts every key that is not a text-selection or copy shortcut to Rust over a script message handler. Rust dispatches it through the same keymap as GPUI. The WebView is non-editable, so there is no text field in it that legitimately wants letter keys. Apple's WebKit headers confirm that app user scripts still run when `WKWebpagePreferences.allowsContentJavaScript` is `false`, so the design is sound in WebKit.
- **How Fini reaches those WebKit settings.** wry and gpui-component do not expose `WKContentWorld` or `allowsContentJavaScript`; wry's initialisation scripts and IPC handler run in the **page** world, where a hostile message could post to them. Fini therefore does not use wry's script or IPC APIs at all. It takes the underlying `WKWebView` through wry's macOS extension (`WebViewExtMacOS`, which returns the objc2 `WKWebView`) and, through `objc2-web-kit`: sets `allowsContentJavaScript = false` on the configuration's default webpage preferences and again per navigation in the navigation delegate; adds the key script with `WKUserScript` `initWithSource:injectionTime:forMainFrameOnly:inContentWorld:` in a named world (`WKContentWorld.worldWithName("fini")`); and registers the message handler with `addScriptMessageHandler:contentWorld:name:` for that world only, so the handler object does not exist in the page world. If a setting must be applied before the `WKWebView` is created and wry does not allow it, Fini forks the thin gpui-component WebView element and constructs the `WKWebView` itself with objc2. The spike proves this with an explicit check (below).
- **Focus problem — never keep focus.** After any click inside the message (to select text or follow a link), focus returns to the GPUI reader element on the next key that is not a selection shortcut.

### Option B — Blitz, an HTML/CSS renderer that draws in the GPUI scene

[Blitz](https://github.com/DioxusLabs/blitz) is DioxusLabs' Rust HTML/CSS engine: html5ever for parsing, Servo's Stylo for CSS, Taffy for layout, Parley for text. It renders to a scene that can be drawn inside a Rust GPU app, so it has neither the overlay problem nor the focus problem: the email becomes part of the GPUI scene, overlays draw above it, and every key goes to GPUI.

Problems:

- **Maturity.** The README calls it pre-alpha, with a capable renderer but bugs and missing features ([Blitz README](https://cdn.jsdelivr.net/gh/dioxuslabs/blitz@main/README.md)). `blitz-html` was at 0.3.0-alpha.4 in May 2026 ([lib.rs](https://lib.rs/crates/blitz-html)). CSS coverage is incomplete, with a published support matrix at blitz.is/status/css ([Dioxus 0.7 notes](https://github.com/DioxusLabs/dioxus/releases)).
- **Project direction is open.** A Dioxus discussion asks whether Blitz should continue now that Servo is maintained again ([DioxusLabs discussion 1519](https://github.com/DioxusLabs/dioxus/discussions/1519)).
- **Integration work.** Blitz targets Vello/wgpu; GPUI draws through its own Metal renderer on macOS. Fini must either rasterise Blitz output to a texture GPUI can draw, or translate Blitz's paint commands into GPUI primitives. Either is real work.

Point in its favour for email specifically: email HTML uses old CSS (tables, inline styles, `bgcolor`, fixed widths), not grid, animations or modern JavaScript frameworks. The CSS gap that matters for the web matters less for mail. The spike measures this directly instead of assuming it.

### Option C — Fini's own renderer from sanitised HTML

Convert sanitised HTML to a GPUI element tree: paragraphs, headings, links, lists, images, simple tables. This is what a terminal mail client does, with more polish.

It is safe, fast and keyboard-native, and it renders a plain or lightly formatted message well. It renders a marketing email or an invoice built from nested tables badly. It is kept as the **fallback** (below), not as the primary renderer.

### Always: sanitise first, whichever engine draws

All HTML passes through [ammonia](https://github.com/notriddle/ammonia), a whitelist sanitiser built on html5ever that guards against script injection, layout breaking and clickjacking ([ammonia README](https://docs.rs/crate/ammonia/4.1.2/source/README.md)), before any renderer sees it. The policy removes `script`, `iframe`, `object`, `embed`, `form`, `input`, `button`, `base`, `meta http-equiv=refresh`, event-handler attributes, and `javascript:` URLs. `data:` URLs are removed except the raster image types `data:image/png`, `data:image/jpeg`, `data:image/gif` and `data:image/webp`; `data:image/svg+xml` is removed, because SVG can carry script, event handlers and external references, and Blitz, the fallback renderer and WebKit treat it differently. The same rule applies to `data:` URLs inside inline CSS. Remote `src` and CSS `url()` references are rewritten to an internal `fini-blocked:` scheme that only the remote-image policy can resolve. `cid:` references are rewritten to the local MIME part. MIME parsing uses [mail-parser](https://docs.rs/crate/mail-parser/latest), which flattens the MIME tree into text bodies, HTML bodies and attachments per RFC 8621.

In the WebView path, defence is layered: JavaScript is disabled for page content, a [WKContentRuleList](https://developer.apple.com/documentation/webkit/wkcontentrulelist.md) blocks every network load not on Fini's allow list, and the navigation delegate cancels every navigation and hands the URL to the link handler.

### The thread view with a WebView (Option A only)

A native `NSView` is not clipped by GPUI's scroll containers or clip rectangles, so a thread of several HTML cards needs its own layout plan. Fini uses **one `WKWebView` per expanded HTML card**, not one per thread. One WebView per thread was rejected because Fini's card headers, attachment strips and agent summary blocks would then have to be drawn as HTML inside the email's rendering surface, which REQ-RDR-26 forbids.

- **Clipping.** Every card WebView is a subview of a single container `NSView` that Fini places exactly over the reader pane's rectangle, with `wantsLayer = true` and `masksToBounds = true`. AppKit clips the WebViews at the pane edges, so no email pixel draws over the sidebar, list, toolbar or footer.
- **Card height.** The trusted script in the isolated world reports `document.documentElement.scrollHeight` on load and on every `ResizeObserver` change. Fini sizes the WebView to that height (it never scrolls internally) and lays out the GPUI card around it; GPUI's scroll offset moves the WebViews' frames on each frame.
- **WebView count.** WebViews are pooled. At most 8 are live: those intersecting the visible pane plus one screen above and below. A card leaving that window is replaced by its `takeSnapshot` bitmap drawn as a GPUI image, and its WebView returns to the pool. A collapsed card never holds a WebView.

The week-one spike measures this with the 30-message thread (below).

### Week-one spike plan

Goal: pick the primary renderer with evidence, in five working days.

**Corpus (day 1).** Export 20 real messages from Patrick's accounts as `.eml`, chosen to cover: a Stripe or Xero invoice; a GitHub review request; a GitHub Actions failure; a Google Workspace security alert; a DocuSign or contract notice; two marketing emails from different ESPs (Mailchimp, Customer.io); an Outlook-authored reply with `divRplyFwdMsg`; a newsletter with a dark-mode `prefers-color-scheme` block; a plain-text-only message; a `format=flowed` message; a message with `cid:` inline images; a right-to-left language message; a message over 1 MB of HTML; an AWS or Linear notification; a Superhuman-sent message; a calendar invite; a phishing sample from a public corpus; a message with a hidden prompt-injection span; a 30-message thread.

**Harnesses (days 1–2).**
- `spike-webview`: GPUI window, gpui-component WebView, the snapshot swap, the key-forwarding user script in an isolated content world (set through objc2 as above), the content rule list, and the pooled one-WebView-per-card thread layout.
- `spike-blitz`: GPUI window, Blitz document rasterised to a texture drawn as a GPUI image, links hit-tested by Fini.
- Both read the same sanitised HTML from the same pipeline.

**Measurements (days 3–4).** For each message and each harness: a screenshot beside Apple Mail's rendering of the same `.eml`.

| Criterion | Measure | Pass bar |
|---|---|---|
| Fidelity | Blind score 0–2 per message against Apple Mail (0 broken, 1 readable with defects, 2 equivalent) | ≥ 34 of 40, and no 0 on the invoice, security alert, contract or GitHub messages |
| Overlay | Command palette over the reading pane | Palette fully visible, no flash on open or close at 120 Hz |
| Keys | `J`, `K`, `E`, `H`, `⌘K` after clicking inside the message body | All five reach GPUI on the first press |
| Text selection | Select and copy a paragraph | Works, and `⌘C` copies the selection |
| Open time | Thread with 1 MB HTML from cache to first paint | ≤ 150 ms on an M1 |
| Memory | 30 threads opened in sequence | Resident growth ≤ 150 MB, returns on close |
| Accessibility | VoiceOver reads the body | Text reachable and in reading order |
| Thread scroll | The 30-message thread with every card expanded, scrolled top to bottom and back at 120 Hz in a screen recording | No email pixel drawn outside the reader pane in any frame; each card's height within 1 px of its content height (no inner scroll bar, no cut-off text); live WebView count never above 8 (WebView only); resident growth ≤ 300 MB |
| Script isolation | (WebView only) A corpus message whose inline script would set `document.title` and call `window.webkit.messageHandlers.fini.postMessage` | Title unchanged (page JS off); the page-world call throws because the handler does not exist there; the isolated-world key script still posts `J` to Rust |
| Windows | Builds and renders on Windows 11 | Builds; fidelity checked on 5 of the 20 |

**Hard and waivable bars.** A candidate must meet every **hard** bar to be chosen: Fidelity, Overlay, Keys, Text selection, Accessibility, Thread scroll and (for WebView) Script isolation. These protect REQ-RDR-06, REQ-RDR-07, REQ-RDR-28 and REQ-RDR-30 to REQ-RDR-31; a renderer that fails one would break a requirement on day one. **Open time**, **Memory** and **Windows** are waivable: a candidate that misses one can still be chosen, but the spike document records the measured value, the reason for the waiver, and the follow-up that brings it under the bar (REQ-RDR-09 still applies to the shipped build).

**Decision rule (day 5).**
1. If Blitz meets every hard bar, choose Blitz (this is also the tie-break when both pass, D10). It removes the overlay and focus problems by construction and gives identical rendering on macOS and Windows.
2. Otherwise, if WebView meets every hard bar with the mitigations, choose WebView, and keep the Blitz harness in the repo to re-run against each Blitz release.
3. Otherwise, ship Option C (Fini's own renderer) as the only renderer for MVP with an "Open in browser" action for the full original (REQ-RDR-32), and escalate.

The result, the scores and the screenshots go in `docs/spikes/html-rendering.md`.

## Remote content

Every remote resource a message references is blocked by default: the full list in REQ-SEC-08 (`img`, CSS `url()`, `@import`, `@font-face`, `link rel=prefetch|preload|dns-prefetch`, `iframe`, `video`, `audio`, `object`), not only images and stylesheets. A banner above the body says how many remote resources were blocked and offers: load once, always load from this sender, always load from this domain. The banner also says, in one line, what loading costs (SEC D3): "Loading remote content tells the sender's servers your IP address and when you read this." A per-account setting can allow remote content from contacts Patrick has written to. A global setting, Settings › Privacy & Security › *Remote content in messages*, chooses **Ask** (the default: block, and show the banner), **Always** (load every remote image from every sender, with no banner) or **Never** (block, and offer no way to load; allow-list entries and "load once" are ignored) (D167).

**Trackers are blocked in every mode**, Always included: the tracker rule below runs before the setting is consulted. Under Always a message whose only blocked resources are trackers shows a quiet "N trackers blocked" line and no choices. Find in the open conversation (REQ-SRC-13) loads nothing to search, but showing a match in a folded message opens it, so under Always its remote content loads as on any opening.

When remote content is allowed, it is fetched by Fini's Rust HTTP client (not by the renderer), with no cookies, no `Referer`, and a generic user agent, then handed to the renderer as local bytes.

**Tracker rule.** Size is known only from what the HTML declares, because measuring an image would mean fetching it. Even when the sender is allowed, Fini never fetches:

1. an `img` whose declared `width` or `height` (HTML attribute, or inline `style` `width`/`height` in `px`) is **2 px or less**;
2. an `img` hidden by inline CSS (`display:none`, `visibility:hidden`, `opacity:0`, or a declared `max-height`/`max-width` of 0) or inside an element hidden the same way;
3. any URL whose host matches the bundled tracker list.

An image with no declared size, from an allowed sender, on a host not on the list, **is fetched**. The banner counts the three blocked groups together as "trackers blocked". This rule is identical to REQ-SEC-10.

## Dark mode for HTML mail

Most HTML mail is designed for a white background. Inverting it blindly breaks logos and brand colours; showing it white in a dark app is glaring. Fini uses three cases:

1. **The message declares dark support** (`<meta name="color-scheme" content="light dark">`, a `color-scheme` CSS property, or an `@media (prefers-color-scheme: dark)` block): render with the dark scheme active, as Apple Mail does ([Litmus guide](https://www.litmus.com/blog/the-ultimate-guide-to-dark-mode-for-email-marketers), [freeCodeCamp guide](https://www.freecodecamp.org/news/dark-mode-in-html-email-everything-you-need-to-know/)).
2. **The message sets no background or text colours** (most plain and lightly formatted HTML): render with Fini's theme text and background colours.
3. **Everything else** (designed mail with explicit colours): render it unchanged on a light "paper" card with rounded corners, inset from the dark reader background, so it reads as a document placed on the dark surface.

A per-message toggle (and a setting for the default) switches between "Original" and "Adapted". Fini does not ship an algorithmic colour inverter in v1.

## Default reader stylesheet

Much HTML mail ships no CSS of its own (GitHub and most other notification mail): an HTML renderer then falls back to the browser's user-agent defaults, which means Times at 16 px, flush against the card's edges. Apple Mail lays its own stylesheet underneath such mail, and so does Fini (D166).

When a message ships **no styles of its own**, that is it has no `<style>` block and declares no `font-family` anywhere (inline `style` or `<font face>`), Fini places a reader stylesheet before the message's own inline styles:

- the system font (`-apple-system`, SF) at 14 px with a 1.5 line height;
- 16 px of padding round the body, in place of the user-agent's 8 px margin;
- text in the theme's primary text colour and links in its link (accent) colour, each for the scheme the message is rendered in, so a message on the light paper card in dark mode keeps dark text;
- images and tables no wider than the column.

The message's inline styles come later in the cascade and still win. Mail that ships its own styles gets nothing from this stylesheet: it renders exactly as before.

## Plain text and the fallback renderer

Plain-text parts are drawn natively in GPUI, with `format=flowed` (RFC 3676) reflowed, URLs linkified, and quoted lines (`>`) drawn as indented quote blocks. A per-message toggle shows the plain-text alternative of a multipart message instead of its HTML. If the HTML renderer fails or times out, the message falls back to Option C automatically and shows a small "simplified view" chip.

## Open in browser

"Open in browser" (message menu, and the fallback action when Option C is the only renderer) gives the full original a second engine. It is constrained because it leaves Fini's protections behind:

- **Location.** The file is written to the REQ-SEC-07 per-session temporary directory (mode `0700`), never beside the cache or in `/tmp`. It is plaintext by necessity, so it is deleted when Fini quits and again at the next launch.
- **Remote references stay blocked.** The exported file is the sanitised HTML with `fini-blocked:` references left in place (a browser cannot resolve them), `cid:` images inlined as raster `data:` URLs, and a `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'">` as the first element of `<head>`, so any remote reference the rewrite missed is refused by the browser too. If Patrick has already allowed remote content for this message, the export still blocks it; the browser is for layout, not for loading.
- **Warning.** Before the first export of a session Fini shows one line: "Links clicked in the browser skip Fini's lookalike-link checks." with Open and Cancel.
- The exported file carries the quarantine attribute like every file Fini writes outside its cache (REQ-ATT-10).

## Links

Every link click goes through Fini's link handler. If the visible link text looks like a URL or domain and differs from the real target's domain, Fini shows the real target and asks before opening. Hovering a link shows the full target in the footer. `mailto:` links open a Fini compose window.

## Metadata panel (`H`)

`H` opens a panel beside (or below, at narrow widths) the focused message. It is the developer's view:

- **Authentication.** The `Authentication-Results` header (RFC 8601, [RFC Editor](https://www.rfc-editor.org/rfc/rfc8601)) written by the receiving provider, parsed into SPF, DKIM (one row per signature, with `d=` and `s=`), DMARC (with policy and alignment), and ARC. Each result shows pass, fail, softfail, neutral or none, with colour plus text. Gmail's own result is shown first, as VISION.md says. Fini's local re-verification with `mail-auth` covers **DKIM and DMARC alignment only** and is shown beside the provider's result, with a disagreement highlighted. Its DNS TXT lookups (DKIM keys, DMARC records) run at sync time and the result is stored with the message, so opening a message or the metadata panel makes no DNS lookup (REQ-SEC-14). SPF is not re-checked locally: it depends on the connecting IP and on DNS at delivery time, which only the receiving server saw, and DNS has often changed by the time the message is read (SEC D4). The SPF row shows the provider's verdict and the label "provider only".
- **Which `Authentication-Results` header is trusted.** Matching on `authserv-id` alone is not enough, because a sender can put `Authentication-Results: mx.google.com; dkim=pass; dmarc=pass` into the message it sends. Fini finds the **boundary hop**, the topmost `Received` header whose `by` host matches the provider's inbound edge, using the "Provider trust boundaries" table in `02-accounts-providers.md` (decisions.md D48, REQ-PRV-38). That table, not this file, gives each provider's boundary host, the internal hops to skip, its `authserv-id` (or, for Microsoft 365, how the header is found by position), where the provider writes its `Authentication-Results` relative to the boundary hop, and its ARC identity; RDR hard-codes no host names. Headers are read top-down and the provider's internal hops are skipped, exactly as REQ-SEC-13 reads them. Where the table puts the provider's header **below** the boundary hop (Google), the verdict is the provider-identity `ARC-Authentication-Results` above the boundary hop, or else the first provider `Authentication-Results` directly below it (only `Received-SPF` in between). Where the table puts it **above** the boundary hop (Microsoft 365), the verdict is the topmost `Authentication-Results` above the boundary hop, or else the provider-identity `ARC-Authentication-Results` above that hop (D62). A message with no boundary hop has no provider verdict. Every other `Authentication-Results` and `ARC-Authentication-Results` (a provider-id header elsewhere, a second provider-id header, a sending tenant's ARC set below the boundary hop, or any foreign `authserv-id`) is shown in a collapsed group headed "Claimed by sender" (D46): it is displayed as the sender's claim and is never used as the message's result, nor for any warning, badge or class decision. If no header qualifies, the panel says "No provider verdict" and shows only the local DKIM/DMARC result.
- **Received chain.** One row per `Received` header, bottom-up (origin first), with host, IP, TLS version where stated, timestamp, and the delay from the previous hop. Hops of over 60 seconds are highlighted.
- **Identity.** `Message-ID`, `In-Reply-To`, `References`, `Return-Path`, `Reply-To` (highlighted when its domain differs from `From`), `Sender`.
- **Lists.** `List-Id`, `List-Unsubscribe` and `List-Unsubscribe-Post` (one-click unsubscribe), `Precedence`, `Auto-Submitted`, `Feedback-ID`.
- **Provider.** Gmail labels and categories, Gmail message and thread IDs, size, internal date.
- **Fini.** Which rule or agent classified the message and why (from the audit log in `08-agents-mcp.md`).

Every value has a copy button.

## Raw source

`⌥⌘U` (Apple Mail's shortcut for raw source) opens the raw RFC 5322 source, fetched with Gmail's `format=raw` on demand. Gmail returns it base64url-encoded in the `raw` field of the response; Fini decodes it and the exact view shows those decoded bytes. It is shown in a monospaced, read-only, searchable view with a toggle for "decoded" (quoted-printable and base64 text parts decoded) and "exact". The view takes the list and reader columns, titled "Raw source", with four tabs over one bordered card: Headers (each field as written, one line per fold, Authentication-Results lines green on pass and red on fail), Source (the whole message, decoded or exact), MIME tree (the parts with filename, transfer encoding and size) and Auth (the parsed results); the decoded/exact toggle, Copy (also ⌘C) and Save as .eml sit at its right (D142, D148). Save as .eml writes the exact bytes into the Downloads folder, named after the subject, and never overwrites an earlier file.

- **At rest.** The fetched raw source is cached encrypted under the SEC cache key (AES-256-GCM, the same protection as cached HTML and attachments, REQ-SEC-06). No plaintext copy is written to disk.
- **Save as .eml** writes the decoded bytes to the location the user picks. The file carries the `com.apple.quarantine` attribute (and the Mark of the Web on Windows), like every file Fini writes outside its cache (REQ-ATT-10), because a `.eml` can contain attachments.

## Agent summaries

An agent registered through MCP can attach a summary to a message or thread (`08-agents-mcp.md`). Fini shows it in a block above the body that cannot be mistaken for mail content: a distinct tinted background, an icon, and a header naming the agent and time ("Summary · Bob via MCP · 09:42"). The summary is plain text. Links in it are not clickable; URLs are shown in full. The block can be collapsed, hidden per agent, or turned off in settings. A summary is never drawn inside the email's own rendering surface, so a message cannot style or overlap it.

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Primary HTML renderer | Decided by the week-one spike with the rule above; Blitz preferred if it meets every hard bar (D10 tie-break) | Deciding now for WebView: overlay and focus problems are documented and would shape the whole UI. Deciding now for Blitz: pre-alpha, fidelity unknown on real mail. |
| Sanitiser | ammonia, before any renderer | Relying on the WebView's JavaScript switch alone: no defence if the renderer changes, and no protection for the fallback renderer. |
| Remote content | Blocked by default; fetched by Fini, never by the renderer | Load by default (Gmail web behaviour): leaks reading time and IP to trackers. A remote image proxy service: needs infrastructure Fini does not run, and breaks the no-cloud principle. |
| Dark mode | Three cases, no inverter | Always invert: breaks logos and branded colours. Always white: glaring in dark mode. |
| Agent summaries | Plain text in a separate, labelled block | Inline rich text in the message: an agent summary could be mistaken for the sender's words, or carry a phishing link. |
| Raw source | Fetched on demand, cached encrypted | Storing raw source for every message: doubles the cache for a rarely used view. Caching it in plaintext: leaves full messages outside SEC D2's protection. |
| Spike gating | Every hard bar must pass; open time, memory and Windows waivable with a recorded reason | Fidelity alone decides: a renderer could pass fidelity and break selection or VoiceOver. |
| WebView thread layout (D63) | One WebView per expanded card, clipped by one container view, pooled to 8 | One WebView per thread: Fini's card chrome and agent summaries would have to live inside the email's rendering surface. One WebView per card, unpooled: a 30-message thread holds 30 WebKit processes' worth of memory. |
| Which Authentication-Results to trust (D62) | Topmost provider header in the position given by 02's "Provider trust boundaries" table (D48); all others shown under "Claimed by sender" (D46) and used for no verdict, warning, badge or class | Match on `authserv-id` alone: a forged `mx.google.com` header passes. Ignore foreign headers entirely: hides evidence a developer wants to see. |
| Local SPF (D61) | Not re-checked; provider verdict only, labelled | Local SPF against the first-hop IP: DNS has changed by read time, so a local "fail" would mostly be noise. |
| Mark as read | Follows `inbox.mark_read` (default When opened), writes Gmail `UNREAD`, reversed with `Shift-U`, not an undo entry (D127) | Local read state: breaks "Gmail is the source of truth". Never mark read: sidebar counts and the Dock badge would never fall. |
| Tracker size (D67) | Declared `width` or `height` ≤ 2 px, CSS-hidden, or tracker-list host | Measuring real size: requires the fetch the rule exists to avoid. |

## Limitations and how they are overcome

- **No renderer is perfect for Outlook-authored HTML.** Messages built for Word's engine use conditional comments and VML. Mitigation: the sanitiser keeps the non-MSO branch of conditional comments, and "Open in browser" exports the message to the default browser under the rules in [Open in browser](#open-in-browser) below.
- **WebView overlays (if WebView wins).** Mitigated by the snapshot swap; anything the swap cannot cover is placed outside the pane.
- **Blitz maturity (if Blitz wins).** Mitigated by keeping the fallback renderer and the WebView harness, and by re-running the spike corpus against each Blitz release in CI.
- **Remote images reveal the IP address once allowed.** Fini has no proxy. Mitigation: the per-sender allow list keeps that exposure to chosen senders, and tracking pixels stay blocked.
- **Authentication-Results can be forged by the sender.** Mitigation: only the topmost provider header in the position given by 02's "Provider trust boundaries" table is trusted; everything else is shown under "Claimed by sender" (D46) and drives no verdict, warning, badge or class; the local `mail-auth` DKIM/DMARC check is shown beside it.
- **Trackers with no declared size are fetched once remote content is allowed.** Size cannot be known without fetching. Mitigation: the bundled tracker host list, and the per-sender allow list that keeps the exposure to chosen senders.
- **"Open in browser" leaves Fini's link checks behind.** Mitigation: the CSP-locked export in a `0700` directory, deleted on quit, with a one-line warning.
- **Windows rendering differs.** If WebView wins, Windows uses WebView2 (Chromium). Mitigation: the spike checks five messages on Windows; Blitz would remove the difference entirely.

## Cross-file dependencies

This file depends on statements in files being revised elsewhere. They must say exactly the following, or the two files disagree.

**15-security-privacy.md (SEC)**

1. **REQ-SEC-10 and D3 (tracker rule):** "Even when remote content is allowed, Fini never fetches: an `img` whose declared `width` or `height` (HTML attribute or inline `px` style) is 2 px or less; an `img` hidden by inline CSS (`display:none`, `visibility:hidden`, `opacity:0`, or a declared zero `max-height`/`max-width`) or inside an element hidden that way; and any URL whose host is on the bundled tracker list. An image with no declared size from an allowed sender on a non-listed host is fetched." Replaces "1×1 or smaller".
2. **REQ-SEC-13 and D4 (which header is trusted):** "The result comes only from the topmost provider `Authentication-Results` in the position, relative to the provider's boundary `Received` hop, that the 'Provider trust boundaries' table in `02-accounts-providers.md` gives (D48, D62). Every other `Authentication-Results`, including a second same-id header and any foreign `authserv-id`, is ignored for verdicts and displayed as claimed, under 'Claimed by sender' (D46), and is never used for any warning, badge or class decision." Replaces "ignores any others present" and the instruction that RDR drop its "Claimed by sender" display; RDR-21 and SEC-13 then state the same behaviour.
3. **D4 and REQ-SEC-14 (local re-verification):** DKIM and DMARC alignment only; SPF is never re-checked locally and shows the provider's verdict labelled "provider only". SEC already says this; it must not add local SPF.
4. **REQ-SEC-06 and D2 (at rest):** the list of encrypted cache contents includes "cached raw RFC 5322 source" beside attachments and rendered HTML.
5. **REQ-SEC-07 (decrypt directory):** the `0700` per-session directory also holds "Open in browser" exports; those files are deleted when Fini quits and at the next launch (there is no viewer-close event for a browser).
6. **REQ-SEC-08:** keeps its full resource list; REQ-RDR-10 cites it by ID, so any change to the list changes RDR-10.
7. **D3 (IP disclosure):** the remote-content control's wording is "Loading remote content tells the sender's servers your IP address and when you read this.", as used in REQ-RDR-11.

**02-accounts-providers.md (PRV)**

1. **"Provider trust boundaries" table (D48, REQ-PRV-38):** for each provider, the inbound boundary host, the internal hops skipped above it, the `authserv-id` (or, where the provider writes none, as Microsoft 365 does, how its header is found by position), and where the provider writes its `Authentication-Results` relative to the boundary hop. REQ-RDR-21 reads the trust boundary from this table by name and states no host names of its own.

**Other files (not under revision now)**

- `12-settings.md`: `inbox.mark_read` already defines the three options and the "When opened" default used by REQ-RDR-29; no change.
- `16-roadmap.md`: the week-one rendering spike includes the Thread scroll and Script isolation bars and the hard/waivable rule.
- `09-keyboard-commands.md` / `11-menus.md`: `Shift-U` / `⇧⌘U` mark unread already exist; REQ-RDR-29 relies on them.

## References

- Blitz (DioxusLabs): https://github.com/DioxusLabs/blitz — README: https://cdn.jsdelivr.net/gh/dioxuslabs/blitz@main/README.md — releases: https://lib.rs/crates/blitz-html
- Future of Blitz discussion: https://github.com/DioxusLabs/dioxus/discussions/1519
- Dioxus releases (native renderer, CSS support notes): https://github.com/DioxusLabs/dioxus/releases
- gpui-component WebView: https://longbridge.github.io/gpui-component/docs/components/webview — source: https://docs.rs/crate/gpui-component/0.5.1/source/src/webview.rs
- gpui-wry (overlay limitation in README): https://docs.rs/crate/gpui-wry/0.5.0/source/README.md — API: https://docs.rs/gpui-wry/0.5.0/gpui_wry/struct.WebView.html
- wry WKWebView backend: https://docs.rs/crate/wry/latest/source/src/wkwebview/mod.rs
- WKContentRuleList: https://developer.apple.com/documentation/webkit/wkcontentrulelist.md
- ammonia sanitiser: https://github.com/notriddle/ammonia
- mail-parser: https://docs.rs/crate/mail-parser/latest
- RFC 8601, Authentication-Results: https://www.rfc-editor.org/rfc/rfc8601
- WKContentWorld: https://developer.apple.com/documentation/webkit/wkcontentworld — WKWebpagePreferences.allowsContentJavaScript: https://developer.apple.com/documentation/webkit/wkwebpagepreferences/allowscontentjavascript
- objc2-web-kit `WKWebView`: https://docs.rs/objc2-web-kit/0.3.2/objc2_web_kit/struct.WKWebView.html — wry macOS backend on objc2: https://docs.rs/crate/wry/latest/source/src/wkwebview/mod.rs
- Gmail `users.messages.get` (`format=raw`, base64url `raw` field): https://developers.google.com/gmail/api/reference/rest/v1/users.messages/get
- Dark mode in HTML email: https://www.litmus.com/blog/the-ultimate-guide-to-dark-mode-for-email-marketers and https://www.freecodecamp.org/news/dark-mode-in-html-email-everything-you-need-to-know/
- Native views above GL layers in other frameworks: https://forums.fusetools.com/t/render-fuse-element-on-top-of-webview/6301

## Requirements

- **REQ-RDR-01** A thread opens as a stack of message cards in which every unread message and the newest message are expanded, other read messages are collapsed to one line each, and focus goes to the oldest unread message, or to the newest message when none is unread.
  Acceptance: Opening a 10-message thread with all read shows 9 one-line cards and 1 expanded card with focus on it; opening a 10-message thread with messages 7–10 unread shows 6 collapsed and 4 expanded cards with focus on message 7.
- **REQ-RDR-02** Quoted history inside a message body (Gmail `gmail_quote`, Outlook `divRplyFwdMsg`, and `>`-prefixed plain text) is collapsed behind an expand control by default.
  Acceptance: For each of the three quote styles in the spike corpus, the quoted block is hidden on open and appears in full after activating the control.
- **REQ-RDR-03** Every HTML body is sanitised with an allow-list policy before any renderer receives it, removing scripts, frames, forms, embeds, event-handler attributes and `javascript:` URLs.
  Acceptance: A test message containing each of those constructs renders with none of them present in the HTML passed to the renderer, and an `img src="data:image/svg+xml,…"` (and the same URL in an inline CSS `background`) is removed while `data:image/png` is kept, verified by a unit test on the sanitiser output.
- **REQ-RDR-04** No script contained in an email executes in any renderer.
  Acceptance: A message whose script would change the page title or post a network request produces no title change and no request in a network capture.
- **REQ-RDR-05** The primary HTML renderer is chosen by the week-one spike using the corpus, criteria, hard and waivable bars, and decision rule in this file, and the result is recorded in `docs/spikes/html-rendering.md`.
  Acceptance: The spike document exists with per-message fidelity scores and every table measurement for both harnesses, shows the chosen renderer meeting every hard bar (fidelity, overlay, keys, text selection, accessibility, thread scroll, and script isolation for WebView), and gives a recorded reason for any waived open-time, memory or Windows bar.
- **REQ-RDR-06** While a message is displayed, `J`, `K`, `E`, `H` and `⌘K` reach Fini's keymap on the first press, including immediately after the user clicks inside the message body.
  Acceptance: An automated UI test clicks inside the body then sends each key; each produces its Fini action with no extra key press.
- **REQ-RDR-07** The command palette, shortcut overlay and context menus are fully visible when they overlap the reading pane, with no flash on open or close.
  Acceptance: A screen recording at 120 Hz of opening and closing the palette over an HTML message shows the palette whole in every frame and no frame where the reading pane is blank.
- **REQ-RDR-08** A rendering failure or a render that exceeds 2 seconds falls back to the built-in simplified renderer and marks the message "simplified view".
  Acceptance: Injecting a renderer error for one message shows its text in the simplified renderer with the chip visible, and other messages are unaffected.
- **REQ-RDR-09** A thread whose HTML body is 1 MB or smaller reaches first paint within 150 ms from the local cache on an Apple M1.
  Acceptance: A benchmark over the spike corpus reports a p95 time to first paint of 150 ms or less on an M1 machine.
- **REQ-RDR-10** No remote resource of any kind listed in REQ-SEC-08 (`img`, CSS `url()`, `@import`, `@font-face`, `link rel=prefetch|preload|dns-prefetch`, `iframe`, `video`, `audio`, `object`) is requested when a message is opened, unless the user loads it once or the sender or the sender's domain is on the allow list.
  Acceptance: Opening a fixture from a sender not on the allow list that references 10 remote images plus one of each other listed resource type produces zero outbound requests in a network capture, and the banner reports every blocked resource.
- **REQ-RDR-11** The remote-content banner offers "load once", "always from this sender" and "always from this domain", states that loading reveals the user's IP address and reading time to the sender's servers, and each choice takes effect without reopening the message. "Load once" lasts while the message is open, also when Fini changes between light and dark; so do quotes that were opened and a switch to the plain-text part. The change downloads nothing again.
  Acceptance: The banner text contains the IP-address note; choosing each option on a test message loads its images in place; reopening a second message from the same sender or domain loads images only for the persistent choices.
- **REQ-RDR-12** Allowed remote resources are fetched by Fini's own HTTP client with no cookies and no `Referer` header, and the tracker rule is applied even for allowed senders: images with a declared `width` or `height` of 2 px or less, images hidden by inline CSS, and URLs on the bundled tracker list are never fetched, while images with no declared size from non-listed hosts are fetched.
  Acceptance: On an allowed sender's fixture, a capture shows no `Cookie` or `Referer` header; an `img` with `width="1" height="1"`, one with `style="width:2px;height:2px"`, one with `style="display:none"` and one on a tracker-list host are not requested; an image with no declared size on another host is requested; and the banner reads "4 trackers blocked".
- **REQ-RDR-13** In dark mode, a message that declares dark-mode support renders with its dark styles; a message with no colours renders in theme colours; any other message renders unchanged on a light card.
  Acceptance: The three corresponding corpus messages, opened in dark mode, render in their respective styles, checked against reference screenshots.
- **REQ-RDR-14** Each message has an Original/Adapted toggle for dark-mode rendering, and a setting chooses the default.
  Acceptance: Toggling a light-card message to Adapted re-renders it in theme colours; changing the setting changes the state new messages open in.
- **REQ-RDR-15** Plain-text bodies render natively with `format=flowed` reflow, linkified URLs and indented quote blocks, and a multipart message can be switched to its plain-text part.
  Acceptance: The corpus `format=flowed` message reflows on window resize, its URLs are clickable, and the toggle on a multipart message shows its text/plain part.
- **REQ-RDR-16** `cid:` references in HTML resolve to the message's own inline MIME parts without any network request.
  Acceptance: The corpus message with inline images shows all of them with remote loading blocked and no outbound request.
- **REQ-RDR-17** A link whose visible text names a different domain from its real target shows the real target and asks for confirmation before opening.
  Acceptance: Clicking a link with text `paypal.com` and target `example.net` shows a confirmation naming `example.net`; a link whose text matches its target opens without a prompt.
- **REQ-RDR-18** Every link opens through Fini's link handler; the renderer itself never navigates.
  Acceptance: Clicking any link in the corpus leaves the message displayed, and the default browser (or Fini compose for `mailto:`) receives the URL.
- **REQ-RDR-19** `H` toggles a metadata panel for the focused message showing parsed SPF, DKIM (one row per signature), DMARC and ARC results from the provider's `Authentication-Results` header.
  Acceptance: For a Gmail message with two DKIM signatures, the panel shows one SPF row, two DKIM rows with their `d=` and `s=` values, one DMARC row and the ARC result, matching the raw header.
- **REQ-RDR-20** The metadata panel shows Fini's local DKIM and DMARC-alignment re-verification beside the provider's result and highlights any disagreement; SPF shows the provider's verdict only, labelled "provider only", and is not re-checked locally. The DKIM and DMARC DNS TXT lookups run at sync time and their result is stored with the message; opening a message makes no lookup (REQ-SEC-14).
  Acceptance: A message whose body was altered after signing shows provider `dkim=pass` with a local "fail" result, highlighted; the SPF row of any message shows the "provider only" label and no local SPF result. After that message has synced, opening the message and the metadata panel makes no DNS query (packet capture).
- **REQ-RDR-21** The message's authentication result is the single provider verdict that REQ-SEC-13 chooses, anchored on the provider's boundary hop (the topmost `Received` by the inbound boundary host, read top-down past the provider's internal hops) as defined in the "Provider trust boundaries" table in `02-accounts-providers.md` (REQ-PRV-38, D48, D62): for a provider that writes its header below the boundary hop (Google), the provider-identity `ARC-Authentication-Results` above that hop, or else the first provider `Authentication-Results` directly below it; for a provider that writes it above the boundary hop (Microsoft 365), the topmost `Authentication-Results` above that hop, or else the provider-identity `ARC-Authentication-Results` above it. A message with no boundary hop shows "No provider verdict". Every other `Authentication-Results` and `ARC-Authentication-Results` header, same-id or foreign, is shown under "Claimed by sender" (D46) and is never the result nor an input to any warning, badge or class decision.
  Acceptance: the fixtures are REQ-SEC-13's sanitised captures of real Gmail and Exchange Online deliveries, with the provider's own header order unchanged, each a `dmarc=fail` message. (G1) The Gmail capture, with Google's `ARC-Authentication-Results` and `Authentication-Results: mx.google.com; … dmarc=fail` where the 02 table places them, plus a forged `Authentication-Results: mx.google.com; dkim=pass; dmarc=pass` lower down among the headers that arrived with the message and a forged `Authentication-Results: evil.example; dkim=pass`, shows fail as the result and lists both forged headers only under "Claimed by sender". (G2) G1 with the ARC set removed still shows fail, taken from the `Authentication-Results` directly below the `by mx.google.com` boundary hop. (M1) The unmodified Exchange Online capture, whose `Authentication-Results` has no `authserv-id` and sits above the `*.mail.protection.outlook.com` boundary hop under the internal `*.prod.outlook.com` hops, shows Microsoft's DMARC fail and lists nothing under "Claimed by sender". (M2) M1 with a forged `Authentication-Results: … dmarc=pass` and a sending tenant's `ARC-Authentication-Results: i=1; mx.microsoft.com 1; … dmarc=pass`, both below the boundary hop, still shows fail and lists both under "Claimed by sender". (N1) G1 with its boundary hop removed shows "No provider verdict". In G1, M1 and M2 the DMARC-fail banner (REQ-SEC-15) shows, and no forged or sending-tenant header changes the message's class or adds a badge. A code check finds no boundary host or `authserv-id` literal in the RDR display code; both are read from the 02 table's data file.
- **REQ-RDR-22** The metadata panel lists the Received chain origin-first, with host, IP, timestamp and the delay from the previous hop, and highlights hops slower than 60 seconds.
  Acceptance: For a message with 5 Received headers, the panel shows 5 rows in origin-first order with delays that sum to the total transit time, and a 90-second hop is highlighted.
- **REQ-RDR-23** The metadata panel shows `Message-ID`, `In-Reply-To`, `References`, `Return-Path`, `Reply-To`, `List-Id`, `List-Unsubscribe`, the provider labels, size and internal date, each with a copy button. As the design frame draws it, the grid shows the fields the message carries; a missing one is left out of the grid and reads "none" in the panel's data (D134).
  Acceptance: Each field's copy button puts exactly the header value on the clipboard; a missing header shows "none" in the panel's data and is not drawn in the grid.
- **REQ-RDR-24** A `Reply-To` whose domain differs from the `From` domain is highlighted in the metadata panel. The card header shows it when it is another organisation, by the rules of REQ-SEC-16 (D192).
  Acceptance: A message from `billing@vendor.com` with `Reply-To: pay@other.net` shows the highlight in both places.
- **REQ-RDR-25** `⌥⌘U` opens the raw source of the focused message in a read-only, searchable, monospaced view, fetched on demand, with a decoded/exact toggle and "Save as .eml".
  Acceptance: The view's exact mode is byte-identical to the base64url-decoded `raw` field of Gmail's `format=raw` response for the message, and the saved `.eml` has the same SHA-256 as those decoded bytes.
- **REQ-RDR-26** An agent summary appears in a separate block above the message body, labelled with the agent's name and time, styled distinctly from mail content, as plain text with non-clickable URLs.
  Acceptance: A summary posted by a test MCP client shows the label "Summary · <client name> via MCP · <time>", a URL in it is not a link, and the block sits outside the email's rendering surface.
- **REQ-RDR-27** Agent summaries can be collapsed per message, hidden per agent, and turned off globally.
  Acceptance: Each of the three controls removes the summary block from view, and the per-agent and global choices persist across restarts.
- **REQ-RDR-28** VoiceOver can read the body text of a displayed message in reading order.
  Acceptance: With VoiceOver on, reading the focused message of the invoice and newsletter corpus messages speaks their text in document order.
- **REQ-RDR-29** Opening a message marks it read according to the `inbox.mark_read` setting (default "When opened"; "After 2 s in reader" and "Manually" also offered) by removing Gmail's `UNREAD` label; this automatic mark-read is not an undo entry, so `U` or `Cmd-Z` right after Done undoes the Done rather than the next thread's mark-read (D127), and `Shift-U` marks the thread unread by adding `UNREAD` to its newest message.
  Acceptance: With the default, opening an unread message makes `messages.get` return no `UNREAD` label; with "After 2 s in reader", leaving the thread after 1 s leaves `UNREAD` present and staying 2.5 s removes it; pressing `E` on one thread opens the next, marks it read, and `Cmd-Z` then returns the first thread to the inbox while the next stays read, with only the Done on the undo stack; `Shift-U` on a read thread adds `UNREAD` to its newest message only.
- **REQ-RDR-30** If the WebView renderer is chosen, each expanded HTML card uses its own pooled `WKWebView`, sized to its content height and clipped at the reader pane edges by one container view, with at most 8 WebViews live at once.
  Acceptance: Scrolling the corpus 30-message thread with every card expanded, recorded at 120 Hz, shows no email pixel outside the reader pane in any frame, no inner scroll bar or cut-off text in any card, and a live WebView count of 8 or fewer throughout.
- **REQ-RDR-31** If the WebView renderer is chosen, page JavaScript is disabled through `WKWebpagePreferences.allowsContentJavaScript`, the key-forwarding script runs only in an isolated `WKContentWorld`, and its message handler exists only in that world, all set on the underlying `WKWebView` through objc2 rather than through wry's page-world script or IPC APIs.
  Acceptance: A fixture whose inline script sets `document.title` and calls `window.webkit.messageHandlers.fini.postMessage` leaves the title unchanged and delivers no message to Rust, while pressing `J` after clicking in the body still reaches Fini through the isolated-world script.
- **REQ-RDR-32** "Open in browser" writes the sanitised message to the REQ-SEC-07 `0700` per-session temporary directory with a `default-src 'none'` Content-Security-Policy and all remote references still blocked, deletes it on quit and at the next launch, and first warns that links opened there skip Fini's checks.
  Acceptance: Exporting a fixture with remote images shows the warning line, writes the file under the per-session directory with mode `0700` on the directory, makes zero remote requests in a network capture while the browser displays it, and the file is gone after quitting Fini.
- **REQ-RDR-33** Fetched raw source is cached only encrypted under the SEC cache key, and "Save as .eml" writes a file carrying the quarantine attribute.
  Acceptance: After opening the raw source of a fixture with a unique subject, `strings -a` over Fini's whole cache directory does not find that subject, and `xattr -p com.apple.quarantine` on the saved `.eml` returns a value naming Fini.
- **REQ-RDR-34** HTML mail that ships no styles of its own (no `<style>` block, no `font-family`) renders with Fini's reader stylesheet underneath its inline styles: the system font at 14 px with a 1.5 line height, 16 px of body padding, theme text and link colours for the render scheme, and images no wider than the column. Mail that ships its own styles renders exactly as it would without the stylesheet (D166).
  Acceptance: A fixture GitHub notification (no CSS) renders in the system sans font, not Times: its glyph run matches `system-ui` at 14 px; its first ink is at least 16 px from the left edge; consecutive lines are 21 px ± 1 apart; its link pixels are the theme link colour; its text meets 4.5:1 contrast on the light and on the dark scheme; and a 1200 px image in it lays out no wider than the column. A fully styled fixture newsletter renders pixel-identical with and without the stylesheet.
- **REQ-RDR-35** An HTML body is laid out at the width of its column or 520 pt, whichever is wider. In a column narrower than 520 pt the body is drawn at full size, neither wrapped tighter nor scaled down, and scrolls sideways inside its card with a scroll bar under it; the subject, From Row, buttons, banner and attachments stay at the pane's width. Columns of 520 pt or more, and plain-text bodies at any width, are unaffected (D176).
  Acceptance: In a ~420 pt reading pane a GitHub-style table fixture (name, comment, time) is drawn 520 pt wide and under 300 pt tall, clipped to the column; a trackpad swipe and shift+wheel each move only the body sideways, to its right edge and no further, while the From Row, buttons and attachments do not move; a vertical wheel over the body scrolls the reader; a link beyond the column is clickable once scrolled into view; a plain-text body wraps within the column. In a wide pane the same table fills the column with no sideways scroll.
- **REQ-RDR-36** Over an HTML body the cursor says what is under it: a pointing hand only over a link, an I-beam over text, and an arrow elsewhere. Each mouse move hit-tests the laid-out email at the point, mapped through a shrunk email's scale and a sideways scroll (REQ-RDR-35); it never lays the email out again or repaints it, and the cursor is redrawn only when what is under it changes (D181).
  Acceptance: On a fixture with a link, a line of text and an empty block, moving over each gives pointing hand, I-beam and arrow, and beside the text on its line gives arrow; forty moves cause no paint and no relayout; in a shrunk fixed-width email the button is a link where it is drawn; in a narrow pane scrolled to its right edge the button beyond the column is a link where it is drawn.
- **REQ-RDR-37** Text in an HTML body can be selected and copied: a drag selects from the press to the mouse, wherever it goes, a double click selects a word, a triple click a paragraph, and a click clears the selection. `⌘C` copies it as plain text (a tab between table cells, a line break between rows and blocks) and `⌘A` selects the message being read; both are the reader's after a press on a message body, or while the reading pane has key focus, and otherwise stay with the list and the text fields. A link opens when the button comes up without a drag. Text that cannot be seen is never selected or copied: `display:none`, `visibility:hidden`, zero opacity, transparent, under 3 px, clipped away, off the page, or the colour of a solid background behind it. The tint is drawn over the email's image; selecting never lays out, repaints or fetches anything, and scrolling and hovering never read the text layout (D184).
  Acceptance: In 17 fixture layouts (wrapped lines, nested tables, lists, floats, right-to-left, 20,000 px down) at 1x, 1.5x and 2x and in both schemes, a word painted in its own colour has all its ink inside the rectangle selecting it gives, to within 3 px at either side, and a drag and a double click on the ink copy exactly that word; a drag over a hidden preheader copies none of it; a drag that starts on a link opens nothing and a click opens it; `⌘A` `⌘C` after a click in a message copies its visible text and selects no thread in the list; in an email shrunk to its column, and in one scrolled sideways, a double click selects the word drawn there; the reader's paint count does not change.
- **REQ-RDR-38** An HTML body is painted in strips of rows, each when it first comes on screen, and only the strips on screen and about a screen either side are kept. How long an email is changes neither what is painted to open it nor how much memory its picture takes. The strips together are the picture the email has when painted in one piece, with no line between them at any scale. Redrawing, hovering and selecting paint nothing (D186).
  Acceptance: In 12 fixture layouts (tables, gradients, see-through, clipped, rotated, absolute, fixed and sticky boxes) at 1x, 1.5x and 2x, any range of rows matches the same rows of the whole picture; in an email of 1,500 lines, 150,000 pt tall, only the strips on screen are painted on opening, the number kept stays bounded while scrolling to the end, and the last line is drawn and its link opens; scrolling back over what was just read paints nothing.
- **REQ-RDR-39** Remote pictures that may load are downloaded beside the window, never on its thread: the message opens at once and they appear as they arrive, in groups. A picture whose `width` and `height` the message gives keeps its room from the start, also with `height:auto`, and moves nothing when it lands. One without a size that lands above the top edge of the column leaves the text on screen where it is; one on screen moves what is below it once. Each picture of a message is asked for once: quotes, colours and width ask for none again, and the last 5 messages (50 MB) keep theirs in memory, never on disk, until the choice of what loads changes or the account is removed. A message left asks for nothing more, and no answer lands in another. At most 6 downloads run at once for a message, none in its first 0.1 s on screen, and no more than 50 MB or 60 s in all. A picture that did not come is an empty box. Which pictures may load is decided as before (REQ-RDR-10 to REQ-RDR-12, REQ-SET-26) (D200).
  Acceptance: With an image server that does not answer, the message is drawn and the window's thread has asked for nothing; once it answers, the pictures are drawn without reopening. Sixty pictures take at most eight layouts. The line at the top edge stays within 1 px while pictures land above it. After moving on, only the downloads that ran are finished, and the next message shows only its own pictures. Find, a selection and a second window show the message with the pictures that arrived.
- **REQ-RDR-40** The list of the system's fonts is read once, beside the window, and every HTML rendering gets a copy of its own: messages, Find in them, signatures. What a message does to its copy reaches no other. When macOS says that fonts were installed or removed, the list is read again beside the window, and messages opened from then on use it; one that is open stays as it is. If the shared list cannot be read, a message reads one for itself. An attachment preview runs in a process of its own and reads its own (D202).
  Acceptance: Forty messages read the list once, on no thread but the one for it; five opened at once before it is there share that read. Eight threads at once draw every fixture exactly as with a list of its own. With the shared list failing, every message still opens. A font registered while Fini runs is used by the next message; one whose file is gone is passed over for the next in the message's own list. Two hundred changes in a row are at most ten reads. No other code makes a Blitz document.
- **REQ-RDR-41** A message that Fini has and cannot show says so: "Fini couldn't show this message. It is still in Gmail.", with a button *Open in Gmail*; in an account that is not Gmail's, only the first sentence and no button. Under it stands what the list knows of the message: sender, subject, date and snippet. Its source is kept unchanged for the raw source view, which shows it whole when it cannot be taken apart. The other messages of the conversation and Fini itself go on. An invite that cannot be read as it arrives is told of as the mail it came in. A reply or forward that cannot quote the message does not open and says the first sentence. The log names the account and the place in Fini's code, nothing of the message (D218).
  Acceptance: With a message whose source, HTML, text, files, invite, metadata or raw view cannot be worked out, the reader draws the line, the button opens that conversation in Gmail, and the next message opens and is drawn, byte for byte, as in a Fini that never met the first. Find passes over it and counts it.
