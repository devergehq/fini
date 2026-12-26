# Design parity gate

The app must look like the frames in `~/Documents/email-client.pen`. Two checks enforce this, and both run on every PR in CI's `macos` job, where a failure fails the build:

| Gate | What it checks | Run it locally |
|---|---|---|
| **Structure** | Each mapped design node is drawn. Its bounds are within ±2 pt, and for text the size, weight and colour match. | `cargo test -p fini-app --test app parity -- --nocapture` |
| **Pixels** | The whole frame, rendered offscreen with headless Metal at 2x, stays under its stored mean-difference and changed-pixel thresholds. | `bash scripts/design-gate.sh` |

Both render the **live code path**. The offline provider (`integration/offline.rs`) feeds fixture mail through the real hub, sync and store, as Patrick's Gmail would. No view has a fixture or design-mode branch. Both gates lay text out with the real macOS text system, so text widths are Inter's real advances. Neither depends on the screen it runs on. `scripts/design-diff.sh` is still there for a live screen capture beside a frame while you iterate.

```
.pen frame ──pencil──▶ tree/<frame>.nodes.json ─┐
                        parity/maps/<frame>.map.json ─┼─▶ parity-manifest.py ─▶ parity/frames/<frame>.json ─▶ tests/app/parity.rs
                        tree/variables.json ─┘
frames/<frame>.png ──────────────────────────────▶ tests/app/pixels.rs (design-gate.sh) ◀── parity/thresholds.json
```

## Adding a frame

1. **Export the reference PNG.** Use pencil's `Export` at 1x into `docs/design/frames/<slug>.png`, and add a line to `frames/INDEX.md`.
2. **Dump the node tree.** Add `"<slug>": "<pen node id>"` to `scripts/parity-dump.js`. Run the script with the pencil MCP `execute` tool on the .pen file and save its printed output to a file. Then run `python3 scripts/parity-manifest.py --import <file>`, which writes `docs/design/tree/<slug>.nodes.json` for every gated frame and refreshes `tree/variables.json` (the design's tokens). A hidden node and everything inside it count as not drawn. Read the .pen only through pencil, because it is encrypted.
3. **Write the map** `docs/design/parity/maps/<slug>.map.json`:
   ```json
   {
     "scene": "inbox", "appearance": "light", "size": [1440, 944], "window": "main",
     "nodes": {
       "Sender 1": "row-sender-0",
       "Time 1": { "selector": "row-time-0", "check": "ryh" },
       "Settings Body / Setting Row[0]": { "selector": "set-row-description", "check": "xyw" }
     }
   }
   ```
   - Keys are design node **names**. Where a name repeats, use a ` / `-separated path suffix, with `[i]` for repeated siblings. Never use pen ids, which change when a designer rebuilds a node.
   - `check` picks the edges to compare: `x`, `y`, `w`, `h`, `b` (bottom) and `r` (right, for right-aligned text). The default is `xyh` for text and `xywh` for everything else.
   - `"extends": "<other frame>"` reuses another map. A dark frame extends its light one.
   - `scene` is a `FINI_SCENE` name from `design_capture.rs`. `window` is `main`, `settings`, `compose` or `invites` (the invite card states board, `design_capture::InviteBoard`, which draws the app's own card function in each state).
4. **Give the app a selector.** Put `.probe("<selector>")` on the element that carries the text style. It sets the debug selector and records size, weight and colour in debug builds. Use `.debug_selector(...)` for boxes. A selector the app doesn't draw fails the test.
5. **Generate the manifest.** Run `python3 scripts/parity-manifest.py`, which writes `parity/frames/<slug>.json`. CI runs `--check` and fails on a stale manifest.
6. **Add the test.** Add `#[test] fn parity_<slug_with_underscores>() { real_text("<slug>"); }` to `tests/app/parity.rs`. `parity_every_manifest_has_a_test` fails until you do.
7. **Add the pixel threshold.** Add an entry to `parity/thresholds.json` with `scene`, `appearance`, `window` and `size`, and the values `design-gate.sh <slug>` measures plus a small margin. Then add `#[test] fn pixels_<slug_with_underscores>() { gate("<slug>"); }` to `tests/app/pixels.rs`; `pixels_every_threshold_has_a_test` fails until you do. `"crop": [x, y, w, h]` compares only that part of the frame, for a sheet drawn over a view the build does not have yet (the consent sheet over the calendar). The render and a side-by-side land in `target/design-diff/`.

When design and spec disagree, the design wins.

## Waivers and thresholds

A divergence that waits on a product decision goes in `parity/waivers.json`, keyed `"<node name>"` (every check) or `"<node name> | <aspect>"` (`bounds`, `size`, `weight`, `colour` or `drawn`). Every waiver names its decision and when it expires.

A waiver is held to account in two ways:
- A waived node that matches the design **fails** the test until the waiver is removed.
- A waiver naming no node fails too.

Changing `waivers.json` or `thresholds.json` changes what the gate accepts. The PR template flags both files for review, and CI posts a warning on any PR that touches them. Lower a threshold when the app converges. Never raise one without a reason a reviewer approves.
