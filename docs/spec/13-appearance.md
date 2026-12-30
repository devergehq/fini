# 13 — Appearance (APP)

Status: revised after review 1, 2026-12-10. Prefix `APP`. Related: `10-window-layout.md` (WIN), `12-settings.md` (SET › Appearance), `04-reading-rendering.md` (RDR, HTML rendering engine), `03-inbox-triage.md` (TRI, which owns every view name and the class vocabulary, D31 and D36), design frame `Design Tokens — Light & Dark`.

## Context

Fini's look follows from three lines in VISION.md: *calm, not empty*; *one accent colour*; *dense where data is dense, no decoration*. Patrick lived in Superhuman for years and wants the same quiet, professional surface, with the native feel of Mimestream and Apple Mail rather than a web app in a frame.

This file defines the visual system as **design tokens**: named values that every GPUI view reads from one `Theme` struct. No view hard-codes a colour, size or font. Tokens exist in two themes, Light and Dark, and the app follows the macOS appearance unless the person overrides it.

What appearance does for the four mail classes. View names are 03's (D36):

| Class | Where it is listed (03) | Visual treatment |
|---|---|---|
| 1 Critical | The Critical band at the top of every inbox view | The only red in the app outside errors and destructive buttons: a 3 pt `critical.bar` on the row, the band header and count in `critical.text`, and the toolbar Critical chip (`chip.critical`). Nothing else competes for that hue. |
| 2 Important | Important (in Inbox) | Normal weight, normal contrast. |
| 3 Notifications | Other › Notifications | Bundled per sender into one row by default (SET), `text.secondary` for sender and subject. |
| 4 Marketing | Other › Marketing | `text.secondary`, no unread bold. A **starred** marketing thread also shows in Important (REQ-TRI-05), where it takes the Important treatment. |

## Design tokens

Tokens are named `group.role[.state]`. The tables are the source of truth; `fini-app/src/theme/tokens.rs` mirrors them, and the `theme_contrast` unit test computes every pair in the usage matrix below, for both themes and all eight accent sets, so a token change that breaks contrast fails CI.

Contrast ratios are WCAG 2.x relative-luminance ratios, `(L1 + 0.05) / (L2 + 0.05)` with sRGB linearised per IEC 61966-2-1. Every ratio in this file was recomputed by script from the hex values on 2026-12-10, and the same script reproduced the review's figures for the old values (for example old `text.tertiary` on `bg.sidebar` 4.33). Text pairs must reach **4.5:1** (WCAG 1.4.3 AA); non-text UI such as borders, focus rings, the critical bar, unread dots and account markers must reach **3:1** (WCAG 1.4.11).

### Surfaces and borders

| Token | Light | Dark | Use |
|---|---|---|---|
| `bg.window` | `#FFFFFF` | `#1C1C1E` | List and reader background |
| `bg.sidebar` | `#F5F5F7` | `#151517` | Sidebar background, footer bar |
| `bg.toolbar` | `#FFFFFF` | `#1C1C1E` | Unified titlebar/toolbar (blends with the content below it) |
| `bg.raised` | `#FFFFFF` | `#242427` | Popovers, palette, menus drawn by Fini, compose card, inputs inside them |
| `bg.row.hover` | `#F2F2F5` | `#232326` | Row under the pointer |
| `bg.row.selected` | from the accent set (`selected`) | from the accent set (`selected`) | Selected row when the list has focus. Fini Blue: `#E4ECFA` / `#223253` |
| `bg.row.selected.inactive` | `#ECECEF` | `#2A2A2D` | Selected row when another pane has focus |
| `bg.critical.tint` | `#FDECEA` | `#3A1F1E` | Auth-expired banner, Critical chip, Critical band header |
| `bg.warning.tint` | `#FDF3E1` | `#33291A` | Provider-error and rate-limit banner, "possibly critical" marker |
| `bg.agent.tint` | `#F3F1FA` | `#24222C` | Agent summary block above a message body (RDR) |
| `bg.badge` | `#EDEDF0` | `#2E2E32` | Neutral badges: "new sender", the account filter token |
| `bg.overlay.scrim` | `#000000` at 24 % | `#000000` at 48 % | Behind the palette and modal sheets |
| `border.subtle` | `#E5E5EA` | `#2C2C2F` | Hairline pane dividers (decorative, exempt from 3:1) |
| `border.strong` | `#86868C` | `#77777E` | Input outlines, checkbox borders |
| `danger.fill` | `#C0291D` | `#C4352A` | Destructive button fill (Revoke Access, Empty Trash, Reset All Settings) |

### Foreground tokens

| Token | Light | Dark | Kind | Use |
|---|---|---|---|---|
| `text.primary` | `#1D1D1F` | `#F2F2F4` | text | Subjects, body, labels |
| `text.secondary` | `#5F5F66` | `#A8A8AF` | text | Snippets, help text, class 3 and 4 rows, badge text |
| `text.sender.read` | `#3A3A3F` | `#D4D4D9` | text | Secondary values in the reader's from-row and metadata grid. The list's read sender used it until D170, which fades read rows to `text.secondary` |
| `text.tertiary` | `#66666C` | `#9E9EA5` | text | Timestamps, counts, footer status |
| `accent.text` | from the accent set (`text`) | from the accent set (`text`) | text | Links |
| `accent.on` | `#FFFFFF` | `#FFFFFF` | text | Text on `accent.fill` (default button) |
| `critical.text` | `#B42318` | `#FF8A80` | text | Critical band header and count, Critical chip count, sidebar Critical count |
| `warning.text` | `#8A4B00` | `#F2B45A` | text | Provider-error banner text, "possibly critical" marker |
| `success.text` | `#17693A` | `#6CCB8F` | text | "Synced" status |
| `danger.on` | `#FFFFFF` | `#FFFFFF` | text | Text on `danger.fill` |
| `critical.bar` | `#B42318` | `#FF8A80` | non-text | 3 pt left bar on Critical rows |
| `focus.ring` | from the accent set (`ring`) | from the accent set (`ring`) | non-text | 2 pt keyboard focus ring |
| `unread.dot` | from the accent set (`ring`) | from the accent set (`ring`) | non-text | Unread dot, in the row's leading slot (D170) |
| `bg.row.unread` | from the accent set: `fill` at 5 % over `#FFFFFF` | from the accent set: dark `fill` at 10 % over `#1C1C1E` | surface | An unread row's background, lighter than `bg.row.selected` (D170) |
| `border.strong` | `#86868C` | `#77777E` | non-text | Input outlines |
| `border.success` | `#BFE5CF` | `#24563A` | non-text | Outline of a passing auth badge in the metadata panel (D134) |
| `account.*` | see Account colours | see Account colours | non-text | Account dot and bar |

Composite tokens that 10 and 03 name:

| Composite | Made of | Where |
|---|---|---|
| `chip.critical` | `critical.text` on `bg.critical.tint`, 4 pt radius | Toolbar Critical chip (WIN). It is a tinted chip, not a solid red fill |
| `banner.critical` | `text.primary` and a `critical.text` icon on `bg.critical.tint` | Auth-expired banner (WIN) |
| `banner.warning` | `text.primary` and a `warning.text` icon on `bg.warning.tint` | Provider-error and rate-limit banner (WIN) |
| `marker.possibly_critical` | `warning.text` on `bg.warning.tint` | "possibly critical" row marker (TRI). Amber, not red, because the item is not Critical yet |
| `marker.new_sender` | `text.secondary` on `bg.badge` | "new sender" marker (TRI) |
| `button.destructive` | `danger.on` on `danger.fill` | Destructive buttons (SET, MNU confirmations) |
| `summary.block` | `text.primary` and `text.secondary` on `bg.agent.tint` | Agent summary block (RDR) |

### Usage matrix, with contrast (Fini Blue accent)

Each row is a foreground token; each cell is its ratio on a surface it is actually drawn on. A dash means the pair never occurs. The `theme_contrast` test iterates exactly this matrix.

**Light**

| Foreground | window | sidebar | raised | row.hover | row.selected | row.selected.inactive | critical.tint | warning.tint | agent.tint | Threshold |
|---|---|---|---|---|---|---|---|---|---|---|
| `text.primary` | 16.83 | 15.46 | 16.83 | 15.06 | 14.17 | 14.27 | 14.72 | 15.29 | 15.05 | 4.5 |
| `text.secondary` | 6.33 | 5.82 | 6.33 | 5.67 | 5.33 | 5.37 | 5.54 | 5.76 | 5.66 | 4.5 |
| `text.tertiary` | 5.70 | 5.24 | 5.70 | 5.10 | 4.80 | 4.84 | — | — | 5.10 | 4.5 |
| `accent.text` | 5.73 | 5.26 | 5.73 | — | — | — | — | — | — | 4.5 |
| `critical.text` | 6.57 | 6.04 | — | 5.88 | 5.53 | 5.58 | 5.75 | — | — | 4.5 |
| `warning.text` | 6.80 | — | — | 6.09 | 5.73 | 5.77 | — | 6.18 | — | 4.5 |
| `success.text` | 6.73 | 6.19 | — | — | — | — | — | — | — | 4.5 |
| `critical.bar` | 6.57 | — | — | 5.88 | 5.53 | 5.58 | — | — | — | 3 |
| `unread.dot` | 5.73 | — | — | 5.13 | 4.82 | 4.86 | — | — | — | 3 |
| `focus.ring` | 5.73 | 5.26 | 5.73 | — | 4.82 | — | — | — | — | 3 |
| `border.strong` | 3.62 | 3.32 | 3.62 | — | — | — | — | — | — | 3 |

Pairs on their own fill: `accent.on` on `accent.fill` 5.73; `danger.on` on `danger.fill` 5.87; `text.secondary` on `bg.badge` 5.42.

**Dark**

| Foreground | window | sidebar | raised | row.hover | row.selected | row.selected.inactive | critical.tint | warning.tint | agent.tint | Threshold |
|---|---|---|---|---|---|---|---|---|---|---|
| `text.primary` | 15.22 | 16.31 | 13.84 | 14.02 | 11.39 | 12.80 | 13.47 | 12.75 | 14.01 | 4.5 |
| `text.secondary` | 7.20 | 7.72 | 6.55 | 6.63 | 5.39 | 6.05 | 6.37 | 6.03 | 6.63 | 4.5 |
| `text.tertiary` | 6.39 | 6.85 | 5.81 | 5.89 | 4.78 | 5.37 | — | — | 5.89 | 4.5 |
| `accent.text` | 7.05 | 7.55 | 6.41 | — | — | — | — | — | — | 4.5 |
| `critical.text` | 7.45 | 7.99 | — | 6.87 | 5.58 | 6.27 | 6.60 | — | — | 4.5 |
| `warning.text` | 9.28 | — | — | 8.55 | 6.94 | 7.80 | — | 7.78 | — | 4.5 |
| `success.text` | 8.57 | 9.18 | — | — | — | — | — | — | — | 4.5 |
| `critical.bar` | 7.45 | — | — | 6.87 | 5.58 | 6.27 | — | — | — | 3 |
| `unread.dot` | 7.05 | — | — | 6.49 | 5.27 | 5.93 | — | — | — | 3 |
| `focus.ring` | 7.05 | 7.55 | 6.41 | — | 5.27 | — | — | — | — | 3 |
| `border.strong` | 3.83 | 4.10 | 3.48 | — | — | — | — | — | — | 3 |

Pairs on their own fill: `accent.on` on `accent.fill` 5.45; `danger.on` on `danger.fill` 5.40; `text.secondary` on `bg.badge` 5.72.

**The review's five failures, and what changed.**

| Pair | Old | New | Change |
|---|---|---|---|
| `text.tertiary` on `bg.sidebar` (light) | 4.33 | 5.24 | light `text.tertiary` `#737379` → `#66666C` |
| `text.tertiary` on `bg.row.selected` | 3.94 light / 3.98 dark | 4.80 / 4.78 | light as above; dark `text.tertiary` `#8E8E95` → `#9E9EA5` |
| `text.tertiary` on `bg.row.selected.inactive` | 4.00 light / 4.40 dark | 4.84 / 5.37 | same two changes |
| `border.strong` on `bg.sidebar` (light) | 2.99 | 3.32 | light `border.strong` `#8E8E93` → `#86868C` |
| `border.strong` on `bg.raised` (dark) | 2.93 | 3.48 | dark `border.strong` `#6B6B72` → `#77777E` |

**Other accent sets.** `bg.row.selected`, `accent.*`, `focus.ring` and `unread.dot` change with the accent. The test runs the matrix for all eight sets. The lowest ratios over all eight are: light `text.tertiary` on `bg.row.selected` 4.72 (Pink), `text.secondary` 5.24 (Pink), `critical.text` 5.44 (Pink), `unread.dot` on its own selection 4.57 (Green); dark `text.tertiary` 4.78, `text.secondary` 5.39, `critical.text` 5.58 (all Fini Blue). All pass.

Disabled controls use `text.tertiary` at 60 % opacity, which WCAG exempts as an inactive component.

### Accent

One accent colour at a time. The default is **Fini Blue**. The accent marks only: the focused selection, unread dots, links, the default button and the focus ring. It never marks a mail class; red is kept for Critical, so the two cannot be confused.

Each accent is a set of four values per theme: `fill` (default button, accent fill), `text` (links), `on` (text on `fill`) and `ring` (focus ring and unread dot). In light, `text` and `ring` equal `fill`. The selected-row tint is derived from the set and listed with it: light `selected` = `fill` at 12 % over `#FFFFFF`; dark `selected` = dark `fill` at 30 % over `#1C1C1E`, rounded to the nearest 8-bit value.

| Set | Light `fill` = `text` = `ring` | `on` on `fill` | `text` on `bg.window` | Light `selected` | Dark `fill` | `on` on `fill` | Dark `text` = `ring` on `bg.window` | Dark `selected` |
|---|---|---|---|---|---|---|---|---|
| Fini Blue (default) | `#1F5FD6` | `#FFFFFF` 5.73 | 5.73 | `#E4ECFA` | `#2F64D0` | `#FFFFFF` 5.45 | `#7EA6F8` 7.05 | `#223253` |
| Indigo | `#4F46E5` | `#FFFFFF` 6.29 | 6.29 | `#EAE9FC` | `#5B54E0` | `#FFFFFF` 5.54 | `#A5A1FA` 7.36 | `#2F2D58` |
| Purple | `#7E3BD0` | `#FFFFFF` 6.13 | 6.13 | `#F0E7F9` | `#7E44C9` | `#FFFFFF` 5.90 | `#C3A1F5` 7.89 | `#392851` |
| Pink | `#B8246F` | `#FFFFFF` 5.97 | 5.97 | `#F6E5EE` | `#B03272` | `#FFFFFF` 5.92 | `#F28DC0` 7.57 | `#482337` |
| Teal | `#0B7471` | `#FFFFFF` 5.60 | 5.60 | `#E2EEEE` | `#11706D` | `#FFFFFF` 5.90 | `#4FC9C2` 8.48 | `#193536` |
| Green | `#1D7A3A` | `#FFFFFF` 5.39 | 5.39 | `#E4EFE7` | `#217038` | `#FFFFFF` 6.11 | `#6BCB86` 8.52 | `#1E3526` |
| Sky | `#0369A1` | `#FFFFFF` 5.93 | 5.93 | `#E1EDF4` | `#0A6699` | `#FFFFFF` 6.23 | `#6CC0EE` 8.44 | `#173243` |
| Graphite | `#5B5B63` | `#FFFFFF` 6.73 | 6.73 | `#EBEBEC` | `#5E5E66` | `#FFFFFF` 6.42 | `#B4B4BC` 8.26 | `#303034` |

There is no red, orange or yellow set: red is reserved for Critical, and orange and amber are the warning hue. Every set's hue lies outside the critical hue band (Pink, the closest, is at 330°).

**Follow system accent** maps `NSColor.controlAccentColor` (read through `NSApp.effectiveAppearance` and the `AppleAccentColor` value) to a set by this fixed table, never by a colour-distance guess, and never uses the raw system colour:

| macOS accent | Fini set | Why |
|---|---|---|
| Multicolor | Fini Blue | Multicolor means "the app's own accent" |
| Blue | Fini Blue | Same hue |
| Purple | Purple | Same hue |
| Pink | Pink | Same hue |
| Red | Pink | Red is reserved for Critical; Pink is the nearest hue outside the critical band |
| Orange | Graphite | Orange and amber are the warning hue, so a neutral accent is used |
| Yellow | Graphite | As Orange; yellow also cannot reach 4.5:1 on white as a fill with white text |
| Green | Green | Same hue |
| Graphite | Graphite | Same hue |

Indigo, Teal and Sky are offered only as manual choices.

### The critical hue band

"The critical hue" is defined numerically so REQ-APP-05 can be tested: the **critical band** is every colour whose HSL hue (from its sRGB hex) lies in **345°–360° or 0°–25°** and whose HSL saturation is at least 20 %. `critical.text` (4°, 5°), `critical.bar`, `danger.fill` (4°) and `bg.critical.tint` (6°, 2°) are in the band. No other chromatic token may be: `warning.text` sits at 33° and 36°, `bg.warning.tint` at 39° and 36°, and every accent set and account colour is outside it.

### Account colours

Each account gets one colour, shown as a 6 pt dot on list rows, a 3 pt bar in the sidebar account section, and a 6 pt dot beside the address in compose's From field. The colour is a non-text marker (3:1). The account's name is drawn in a text colour, so the account's colour is never used as text.

Two limits keep account colours apart from the accent and from Critical, measured with CIEDE2000 (ΔE00, computed from CIELAB D65):

- **Against the accent:** ΔE00 ≥ 20 from every Fini Blue value, and ΔE00 ≥ 10 from every value of each of the seven alternative sets, in the same theme.
- **Against Critical:** hue outside the critical band, and ΔE00 ≥ 20 from `critical.text` in the same theme.

The review's example limit was ΔE00 ≥ 20 against all eight accent sets. A script search over the sRGB gamut found no set of eight distinguishable account colours that clears 20 against eight accents spread around the wheel while staying out of the red band and above 3:1 in both themes. The limits above keep the full 20 against the default accent, which is where the review's failure lay (old Blue `#2563EB` was ΔE00 3.2 from Fini Blue), and keep ΔE00 ≥ 10, a clearly visible colour difference, against the alternatives. Recorded as D97.

Auto-assigned in this order; the person can reassign in Settings › Accounts. Ratios are against `bg.window`, then the lowest against any surface the marker is drawn on (`bg.sidebar`, `bg.raised`, `bg.row.hover`, both selected-row states, all accent sets).

| # | Name | Light | vs window | lowest | ΔE00 to Fini Blue | lowest ΔE00 to an alternative | Dark | vs window | lowest | ΔE00 to Fini Blue | lowest ΔE00 to an alternative |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | Teal (design frames, D130) | `#0F766E` | — | — | — | — | `#2DD4BF` | — | — | — | — |
| 2 | Orange (design frames, D130) | `#C2410C` | — | — | — | — | `#FB923C` | — | — | — | — |
| 3 | Blue (design frames, D130) | `#2563EB` | — | — | — | — | `#6B9BFF` | — | — | — | — |
| 4 | Forest | `#1F5130` | 9.22 | 7.76 | 44.5 | 14.5 (Green) | `#33945C` | 4.48 | 3.35 | 44.5 | 13.3 (Green) |
| 5 | Mauve | `#7A5C7F` | 5.73 | 4.82 | 23.8 | 15.6 (Graphite) | `#B99AB0` | 6.73 | 5.04 | 24.7 | 13.1 (Pink) |
| 6 | Olive | `#5E8A12` | 4.10 | 3.45 | 62.6 | 14.0 (Green) | `#8DB33A` | 7.00 | 5.24 | 57.9 | 15.0 (Green) |
| 7 | Umber | `#62410E` | 9.20 | 7.75 | 49.7 | 25.3 (Graphite) | `#A07850` | 4.29 | 3.21 | 42.3 | 25.5 (Graphite) |
| 8 | Mustard | `#8A7A00` | 4.32 | 3.63 | 62.2 | 25.4 (Green) | `#E0D060` | 10.83 | 8.10 | 55.3 | 24.6 (Green) |

The light-theme "lowest" column is set by the Pink selection tint (Ochre on it is 3.08, the lowest of all); the dark one by Fini Blue's (Umber 3.21). Against `critical.text` the closest is Mauve dark at ΔE00 21.2. Between account colours the closest pair is ΔE00 12.5 (Ochre and Mustard, light). Hues run from 36° (Umber, light) to 315° (Orchid, light); Umber dark at 30° is the nearest to the band edge.

The old Blue and Orange are gone: Blue was ΔE00 3.2 from Fini Blue, and Orange (17°) sat inside the red family. Colour is never the only cue: the account's name is beside its marker or in the marker's tooltip, with the full address, and VoiceOver reads it with every row (D215). This covers colour-blind users and more than eight accounts.

### Typography

| Token | macOS | Windows | Size / line / weight at the 13 pt base |
|---|---|---|---|
| `font.ui` | Inter, bundled (D130) | Inter, bundled | 13 / 18 / 400 |
| `font.ui.emphasis` | same | same | 13 / 18 / 600 (selected view) |
| `font.list.sender` | same | same | 14 / 18; 13 / 16 in Compact. Read 400 in `text.secondary`, unread 700 in `text.primary` (D170): the row's lead line, larger than everything under it |
| `font.list.subject` | same | same | 13 / 16; unread 600 in `text.primary`, read 400 in `text.secondary` (D170). Reason chips sit at the end of this line |
| `font.list.snippet` | same | same | 12 / 15 / 400; `text.secondary` when unread, `text.tertiary` when read (D170) |
| `font.list.meta` | same, tabular numerals | same | 11 / 14 / 400, `text.tertiary` |
| `font.reader.body` | System UI, or New York if "Serif reader" is on | Segoe UI Variable / Georgia | 14 / 22 / 400 |
| `font.reader.subject` | same | same | 22 / 27 / 600 (D134) |
| `font.mono` | JetBrains Mono, bundled, falling back to Menlo | JetBrains Mono, falling back to Consolas | 12 / 18 / 400 (headers, raw source, Message-ID) |
| `font.footer` | same as `font.ui` | same | 11 / 14 / 400 |

Fini bundles the design frames' typefaces, Inter and JetBrains Mono (both SIL OFL 1.1), and uses them on every platform (D130, superseding the earlier system-font choice).

### Text size and zoom: two mechanisms, defined

- **Text size** (`appearance.font_size`, Settings › Appearance, 11–18 pt, default 13) is app-wide. It sets the scale factor `f = font_size / 13`. Every typography token **and every height and padding in the density table** is multiplied by `f` and rounded to the nearest whole point, so text never outgrows its row. The toolbar band (`toolbar.height`) is the one exception: it stays 52 pt because the traffic-light position is fixed when a window is created (see Density).
- **Zoom** (`fini.view.zoom_in` / `zoom_out` / `zoom_reset`, shown in View as Make Text Bigger / Smaller / Actual Size, keys from 09) changes only the content of the reader and the compose body, in steps of 10 % from 50 % to 300 %, on top of `f`. It does not change list rows, the sidebar or chrome. The zoom level is kept per window for the session and resets to 100 % at launch.

### Density modes

Values at the 13 pt base; each scales by `f` except `toolbar.height`.

| Token | Compact | Comfortable (default) | Roomy |
|---|---|---|---|
| `list.row.height` | 32 pt (one line: sender · subject · snippet) | 79 pt (the design's card: sender and time, subject, one snippet line; D133) | 98 pt (two snippet lines) |
| `list.row.padding.x` | 12 | 16 | 20 |
| `list.row.padding.y` | 8 | 10 | 12 |
| `list.row.gap` (sender → subject, subject → snippet) | — | 4, 6 | 4, 6 |
| `list.row.divider` | 1 pt `border.subtle` from the text column to the right padding, not on the selected row or the row above it | same | same |
| `sidebar.row.height` | 24 | 28 | 32 |
| `toolbar.height` | 44 (fixed) | 44 (fixed) | 44 (fixed) |
| `footer.height` | 24 | 37 | 37 (D133) |
| `reader.padding.x` | 24 | 40 | 48 (D134) |
| Snippet lines | 0 (inline after subject) | 1 | 2 |

Each row's stack adds up to its height: Comfortable is 10 + 18 (sender) + 4 + 16 (subject) + 6 + 15 (snippet) + 10 = 79, Roomy 12 + 18 + 4 + 16 + 6 + 30 + 12 = 98, and Compact 8 + 16 + 8 = 32.

Example at 18 pt (`f` = 1.385): Comfortable rows are 109 pt, Compact 44 pt, Roomy 136 pt; the Comfortable sender is 19 / 25 pt, the subject 18 / 22 pt and the snippet 17 / 21 pt.

The toolbar is 44 pt in every density (D96, D129): GPUI takes `traffic_light_position` from `WindowOptions` only at window creation, so a toolbar that changed height with density would leave the traffic lights off-centre until the window was recreated. Snippet lines are fixed per density; there is no separate snippet control (SET), because a free value would break the fixed row heights that list virtualisation relies on.

Compact matches Superhuman's dense list; Comfortable matches Mimestream; Roomy matches Apple Mail's classic layout.

### Spacing, radius, motion

- **Spacing scale:** 2, 4, 8, 12, 16, 24, 32, 48 pt. No other values.
- **Radius:** 4 pt (chips and badges), 6 pt (inputs and buttons), 10 pt (popovers and palette), 12 pt (compose card in full screen).
- **Elevation:** one shadow for raised surfaces: `0 8 24` at 18 % black (light), `0 8 24` at 50 % black plus a 1 pt `border.subtle` outline (dark).
- **Motion:**
  - Row removal on Done: 120 ms collapse.
  - Palette open: 90 ms fade and scale from 98 %.
  - Pane resize: no animation.
  - When macOS *Reduce motion* is on, every duration becomes 0 ms.

## HTML mail in dark mode

Most HTML mail is designed for a white page. The setting Settings › Appearance › "HTML mail in dark mode" (`appearance.dark_html`) has three values; mode 1 has three branches.

1. **Adapt (default).**
   - **1a. Dark styles.** If the message declares `@media (prefers-color-scheme: dark)` rules or a `color-scheme` meta or property that includes `dark`, Fini renders it with the renderer's dark scheme active, so the message's own dark palette applies.
   - **1b. No colours.** Otherwise, if the message sets no background colour on `body`, `table` or `td` and no `bgcolor` attribute (plain or lightly styled mail), Fini renders it with `text.primary` on `bg.window`.
   - **1c. Fallback.** Otherwise it renders as mode 2.

   Fini never inverts colours algorithmically: Gmail-app-style full inversion wrecks brand colours and images.
2. **Original on a paper card.** The message renders unchanged on a `#FFFFFF` card with a 12 pt inset and 10 pt radius, inside the dark reader. The dark chrome stays dark, and the mail looks as its sender intended.
3. **Always original.** The same as 2 but full-bleed, with no card inset.

**The per-message toggle** (command `fini.view.original_colours` on `⌥⇧⌘D` in 09, no Windows key, View › Show Original Colours / Adapt Colours) has two states, which is 04's Original/Adapted toggle (REQ-RDR-14): **Adapted** is mode 1 (whichever branch applies), and **Original** is mode 2, or mode 3 when the setting is "Always original". It applies only in dark mode and only to HTML messages, and it never changes other messages.

The heuristic in mode 1 runs on the sanitised DOM produced by RDR, so it works with either rendering engine the RDR spike chooses.

**Fixtures.** Three named fixtures in the RDR corpus (`crates/fini-render/tests/corpus/dark/`) test the branches:

| File | Content | Expected in dark mode under Adapt |
|---|---|---|
| `dark-mq.eml` | Light page with a `@media (prefers-color-scheme: dark)` block that sets `body { background: #101010; color: #EEEEEE }` and swaps a logo via `<picture>` | 1a: background `#101010`, text `#EEEEEE`, the dark logo shown |
| `plain.eml` | HTML with paragraphs and links and no colour declarations | 1b: `text.primary` on `bg.window`, links in `accent.text` |
| `branded-bg.eml` | Newsletter with `bgcolor="#F4F1EA"` tables and a coloured header | 1c: unchanged on a `#FFFFFF` paper card |

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Theme source | Follow macOS appearance by default; manual Light/Dark override | Light-only (fails the must-have); a custom theme engine with user CSS (scope creep, and contrast can no longer be guaranteed) |
| Accent | One accent at a time: Fini Blue plus seven precomputed sets, mapped from the system accent by a fixed table | Raw system accent (yellow or graphite fails contrast on white); per-account accent (blurs the "one accent" principle and collides with account colours); nearest-colour mapping (untestable, and maps Red onto the critical hue) |
| Critical colour | Red is reserved for Critical, errors and destructive buttons, defined as a numeric hue band | Orange for Critical (reads as "warning"); a colour per class (four competing colours make the list noisy, against *calm*) |
| Account palette | Eight colours chosen by script to clear the accent and critical limits; no blue, no orange | The old palette (Blue matched the accent; Orange sat in the red family) |
| Account limit | ΔE00 ≥ 20 against Fini Blue, ≥ 10 against the seven alternatives (D97) | ≥ 20 against all eight sets: no eight-colour palette satisfies it (script search) |
| Toolbar height | 44 pt in every density (D96, D129) | 44 pt in Compact: the traffic lights cannot be moved after window creation in GPUI |
| Text size | One factor scales type and every density height | Fixed row heights with scaling type (text overflows at 18 pt) |
| Zoom | Reader and compose content only, per window | A second global factor (two controls for one effect) |
| Font | System UI font via the OS | Bundled Inter (looks non-native on macOS, and Mimestream and Apple Mail use SF); a bundled serif body (personal taste, offered as an option instead) |
| Dark HTML mail | Adapt, else a paper card | Smart colour inversion (Gmail iOS style: breaks logos and brand colours); always white (a white slab in a dark app at night, which Patrick dislikes in Apple Mail) |
| Possibly-critical marker | Amber (`warning.*`) | Red: the item is not Critical, and red would dilute the band |
| Sidebar material | Opaque `bg.sidebar` | NSVisualEffectView vibrancy: GPUI exposes only window-level blur, not per-view vibrancy; it would differ on Windows, and it lowers text contrast over busy wallpapers |
| Density | Three named modes | A free spacing slider (untestable combinations, and it breaks row-height virtualisation assumptions) |

## Limitations and how they are overcome

- **GPUI has no native NSAppearance-driven controls.** Fini draws every control itself, so they can drift from macOS. Overcome: the tokens copy macOS system colour values where one exists (for example `#F5F5F7`, `#1D1D1F`), and the Settings › Appearance frame is compared against Apple Mail at 100 % zoom during design review.
- **Accessibility settings like Increase Contrast** are not applied automatically to custom-drawn UI. Overcome: Fini reads `NSWorkspace.accessibilityDisplayShouldIncreaseContrast` and swaps in a high-contrast token set: borders become `text.secondary`, and `text.tertiary` becomes `text.secondary`.
- **The system accent can be any colour.** Overcome: the fixed mapping table above.
- **The traffic lights cannot move after window creation.** Overcome: the toolbar height does not vary (D96).
- **HTML mail can carry hostile CSS** (fixed positioning, huge fonts). Overcome: RDR sanitises the HTML, and the reader clips message content to the reader rect, so mail CSS can never restyle Fini's chrome.
- **Windows has no Increase Contrast API that matches macOS.** Overcome: Windows *High Contrast* themes are detected, and Fini switches to the system colours (`SystemColors`) instead of its own tokens.

## Requirements

- **REQ-APP-01** Every colour, font, size, spacing and radius used by a view is read from the `Theme` token struct; no literal colour values appear in view code.
  Acceptance: `rg '#[0-9A-Fa-f]{6}|rgb\(' crates/fini-app/src --glob '!theme/**'` returns zero matches.
- **REQ-APP-02** Fini follows the macOS system appearance by default and switches theme within one frame of the system change, with no relaunch.
  Acceptance: With Theme = System, toggling System Settings › Appearance from Light to Dark recolours every open Fini window within 100 ms.
- **REQ-APP-03** A manual Light or Dark override in Settings › Appearance takes precedence over the system appearance and persists across relaunch.
  Acceptance: Set Theme = Dark with macOS in Light, quit, relaunch: windows open dark.
- **REQ-APP-04** Every foreground/surface pair in the usage matrix meets its threshold (4.5:1 text, 3:1 non-text) in both themes and for all eight accent sets, and every account colour meets 3:1 on every surface its marker is drawn on.
  Acceptance: The `theme_contrast` unit test iterates the usage matrix (rows × the surfaces marked in this file) for Light and Dark and for each of the eight accent sets, plus each account colour on `bg.window`, `bg.sidebar`, `bg.raised`, `bg.row.hover`, `bg.row.selected` and `bg.row.selected.inactive`, and fails if any ratio is below its threshold; with this file's values it reports the lowest text ratio as 4.72 and the lowest non-text ratio as 3.08.
- **REQ-APP-05** Apart from account colours 1–3, which the design frames fix (D130), colours in the critical hue band (HSL hue 345°–25°, saturation ≥ 20 %) are used only by `critical.*`, `danger.*` and `bg.critical.tint`, which appear only on Critical-class mail, error states and destructive buttons.
  Acceptance: A test computes the HSL hue of every chromatic token, accent set and account colour, and finds only `critical.text`, `critical.bar`, `danger.fill` and `bg.critical.tint` in the band; a screenshot review of all manifest frames finds red only on Critical rows, the Critical band, the Critical chip, the auth-expired banner and destructive buttons.
- **REQ-APP-06** Accent colour marks only selection, unread dots and the faint unread-row tint (D170), links, the default button and the focus ring.
  Acceptance: In the Unified Inbox frame with three accounts using the first three palette colours, every pixel cluster within ΔE00 5 of `accent.fill` or `accent.text` belongs to one of those five element types or to the design frames' Blue account dot (colour 3, D130), and no dot of colours 4–8 falls within it.
- **REQ-APP-07** Settings › Appearance offers Fini Blue plus the seven alternative sets in this file and "Follow system accent", which maps the nine macOS accent values by the fixed table.
  Acceptance: Selecting each of the eight sets and running `theme_contrast` passes for all eight; setting the macOS accent to Red with Follow system on selects the Pink set, and Orange and Yellow select Graphite.
- **REQ-APP-08** Each account has an auto-assigned colour from the eight-colour palette, in the listed order, and one name, its Description (D215). In the list the account's dot is the marker, as the design draws it; its tooltip gives the name and the full address (D133).
  Acceptance: Adding three accounts assigns Teal, Orange and Blue; every unified-list row shows the account's dot, and the dot's tooltip shows the name and the full address.
- **REQ-APP-09** Three density modes (Compact, Comfortable, Roomy) set row, sidebar and footer heights to the density table's values multiplied by the text-size factor, keep the toolbar at 52 pt, and Comfortable is the default.
  Acceptance: At 13 pt, switching density measures list rows of 32, 79 and 98 pt and a 44 pt toolbar each time; at 18 pt, Comfortable rows measure 109 pt and the subject and snippet lines are not clipped.
- **REQ-APP-10** UI text uses the bundled Inter on every platform, and headers, raw source and Message-IDs use the monospace token, the bundled JetBrains Mono (D130).
  Acceptance: Inspecting the font of a list row returns Inter, and the raw-source view returns JetBrains Mono (Menlo or Consolas only if the bundled font fails to load).
- **REQ-APP-11** The base font size is adjustable from 11 to 18 pt and scales every typography token proportionally.
  Acceptance: Setting 16 pt makes the list subject 16 pt and the reader body about 17 pt (14 × 16/13), with line heights scaled by the same factor.
- **REQ-APP-12** In dark mode under Adapt, a message with dark-scheme styles renders with its own dark palette, a message with no colours renders in theme colours, and any other HTML message renders unmodified on a white paper card.
  Acceptance: In dark mode, `dark-mq.eml` renders with background `#101010` and text `#EEEEEE`; `plain.eml` renders `text.primary` on `bg.window`; `branded-bg.eml` renders on a `#FFFFFF` card with its `#F4F1EA` tables unchanged; none shows an inverted logo.
- **REQ-APP-13** A per-message toggle in the reader switches that message between Adapted and Original rendering without affecting other messages.
  Acceptance: Toggling message A to Original leaves message B in the same thread in Adapted, and toggling A again returns it to Adapted.
- **REQ-APP-14** When macOS Reduce Motion is enabled, all Fini animations have zero duration.
  Acceptance: With Reduce Motion on, pressing `E` removes the row in the next frame with no collapse animation.
- **REQ-APP-15** When macOS Increase Contrast is enabled, Fini switches to its high-contrast token set.
  Acceptance: With Increase Contrast on, pane dividers render in `text.secondary` and timestamps render at at least 5.8:1 on `bg.window`.
- **REQ-APP-16** Both themes are drawn as the `Design Tokens — Light & Dark` frame in the design file, listing every token in this file with its hex value.
  Acceptance: pen-check finds the frame, and a token-name diff between the frame and `tokens.rs` is empty.
- **REQ-APP-17** Every account colour from 4 to 8 (1–3 are the design frames' own, D130) is at least ΔE00 20 from every Fini Blue value, at least ΔE00 10 from every value of the seven alternative sets, at least ΔE00 20 from `critical.text`, and outside the critical hue band, in the same theme.
  Acceptance: The `theme_contrast` test computes CIEDE2000 for every account colour against every accent value and `critical.text` in both themes, and passes with this file's palette (lowest values 22.7 against Fini Blue, 10.4 against an alternative, 21.2 against `critical.text`).
- **REQ-APP-18** Zoom (Make Text Bigger, Make Text Smaller, Actual Size) scales only the reader and compose content, from 50 % to 300 % in 10 % steps, independently of the text-size setting.
  Acceptance: Two Make Text Bigger steps make the reader body 14 × 1.2 = 16.8 pt while list rows keep their height; Actual Size returns the body to 14 pt.
- **REQ-APP-19** The tokens `bg.warning.tint`, `bg.agent.tint`, `bg.badge`, `danger.fill`, `danger.on` and `critical.bar` exist in both themes, and the composites `chip.critical`, `banner.critical`, `banner.warning`, `marker.possibly_critical`, `marker.new_sender`, `button.destructive` and `summary.block` resolve to the tokens listed in this file.
  Acceptance: A unit test resolves each composite and token name from `tokens.rs` in Light and Dark and finds every one, and the Critical chip renders `critical.text` on `bg.critical.tint`.

## References

- Apple HIG, Dark Mode: https://developer.apple.com/design/human-interface-guidelines/dark-mode
- Apple HIG, Color: https://developer.apple.com/design/human-interface-guidelines/color
- Apple HIG, Typography: https://developer.apple.com/design/human-interface-guidelines/typography
- Apple fonts (SF Pro licence terms): https://developer.apple.com/fonts/
- WCAG 2.2, 1.4.3 Contrast (Minimum): https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html
- WCAG 2.2, 1.4.11 Non-text Contrast: https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html
- WCAG 2.x relative luminance definition: https://www.w3.org/WAI/GL/wiki/Relative_luminance
- Sharma, Wu and Dalal, "The CIEDE2000 Color-Difference Formula" (implementation notes and test data): https://hajim.rochester.edu/ece/sites/gsharma/ciede2000/
- Litmus, dark mode for email: https://www.litmus.com/blog/the-ultimate-guide-to-dark-mode-for-email-marketers
- Mimestream (native Gmail client, density and sidebar reference): https://mimestream.com
- Superhuman (compact list, calm palette): https://superhuman.com
- Linear, the UI redesign (restrained colour, one accent): https://linear.app/now/how-we-redesigned-the-linear-ui
- Microsoft, Windows contrast themes: https://learn.microsoft.com/en-us/windows/apps/design/accessibility/high-contrast-themes
