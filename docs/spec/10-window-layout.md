# 10 — Window and layout (WIN)

Status: revised after review 1, 2026-12-10. Prefix `WIN`. Related: `11-menus.md` (MNU), `13-appearance.md` (APP tokens and density), `03-inbox-triage.md` (TRI, which owns every view and view name, D36), `05-compose.md` (CMP), `07-search.md` (SRC, saved searches), `09-keyboard-commands.md` (KEY, which owns every key binding, D29).

This file names commands and quotes their keys from 09's tables. Where 09 has no binding yet, the command is listed under "Cross-file dependencies" and no key is invented here. Design frames: `Window — Unified Inbox`, `Window — Thread Reading`, `Window — Empty, Loading, Offline States`, `Compose — New Message`, `Compose — Reply Inline`.

## Context

The window is where *keyboard first, calm, fail visibly* (VISION.md) become pixels. Patrick's references pull two ways:

- **Superhuman** has a single list that becomes a full-width thread on `Enter`. Focus stays on one thing, and the keyboard always knows where it is.
- **Mimestream and Apple Mail** use a classic three-pane layout (sidebar, list, reader), which feels native on a wide Mac display and suits machine mail you skim rather than read.

Fini ships **three-pane by default, and the reader can be hidden** (`View › Reader › Off`) for the Superhuman mode. In that mode `Enter` opens the thread full-width and `Esc` returns to the list. The same window serves both, so nothing about triage changes between them.

### Anatomy (Comfortable density, 1440 × 900 window)

The sidebar lists 03's views in 03's order and with 03's names; 10 adds no view of its own (D36).

```
┌──────────────────────────────────────────────────────────────────────────────────┐
│ ● ● ●              │ Important  All accounts      [⌕ Search all accounts  /]  ✎  🤖 │ 44 pt unified toolbar
├────────────────────┼─────────────────────────────────────────┼───────────────────┤
│ Inbox           12 │ ▲ CRITICAL (2)                           │ Contract for sig… │
│   Important      7 │ ▍●      DocuSign   Contract to sign      │ Acme Legal <…>    │
│   Other         41 │ ▍●      Google     New sign-in, Windows  │ to me · 09:14     │
│     Notifications 33│  1 possibly critical in Screener and Other│                   │
│     Marketing    8 │ ─────────────────────────────────────── │  body…            │
│ Screener         3 │ Important (7)                            │                   │
│ Starred            │   ●      GitHub   Review requested #812  │                   │
│ Snoozed            │   ●      Vercel   Production deploy fail │                   │
│ Muted              │                                          │                   │
│ Screened Out       │                                          │                   │
│ Agent Drafts     1 │                                          │                   │
│ SEARCHES           │                                          │                   │
│   Invoices this mo…│                                          │                   │
│ ACCOUNTS           │                                          │                   │
│ ▸ ● Personal ✓     │                                          │                   │
│ ▾ ● Deverge ⟳      │                                          │                   │
│     Drafts · Sent · All Mail · Labels ▸                       │                   │
│ ▸ ● Client  ⚠ auth │                                          │                   │
├────────────────────┴─────────────────────────────────────────┴───────────────────┤
│ E Done  S Star  R Reply  J/K Move  H Headers  ⌘K Commands   │ ⟳ 30 s · Bob: 3 labelled │ 28 pt footer
└──────────────────────────────────────────────────────────────────────────────────┘
   sidebar 224 pt          list 600 pt                         reader flexible
```

### Sidebar contents

| Section | Rows | Owner |
|---|---|---|
| Views | Inbox (unified: the Critical band, then Important), Important, Other, Other › Notifications, Other › Marketing, Screener, Starred, Sent (no count, D172), Snoozed (hidden until snooze ships), Muted, Screened Out | 03 (names, order, counts per REQ-TRI-28) |
| Agent Drafts | The review queue for agent drafts, shown when the MCP server is on | 05 (UI name, D34) |
| Searches | Saved searches, in the order set in 07; hidden when there are none | 07 |
| Accounts | One row per account in account-position order (colour dot, the account's name from its Description, health; D158). A disclosure triangle on each row reveals that account's provider folders and labels: Drafts, Sent, All Mail (Gmail) or Archive (Graph, IMAP), Spam, Trash, then user labels or folders as a tree | 02 (order and position), 03 (filter behaviour) |

A row shows its label and its count, and no key. Holding `⌘` on its own for about 400 ms shows, in each row's count slot, the key that reaches that row, read from the live keymap: `G I`, `G O`, `G N`, `G P`, `G Y`, `G S`, `G M` for the views and `⌘0` to `⌘9` for All accounts and the accounts. Releasing `⌘` hides them at once; any key pressed while `⌘` is down (a `⌘`-shortcut) cancels the reveal, so shortcuts never flash them; losing focus hides them. The hint replaces the count in the same slot, so no row or label moves (D161). Important has no key of its own: `G I` opens Inbox and Important together (09).

A click anywhere on an account's row, its name too, applies the account filter (REQ-TRI-03) and marks the row as selected while the filter is on; a second click keeps it, and "All accounts" above the rows clears it. Only the triangle after the name opens and closes the account's folders, and a name too long for the row ends in "…" before it; clicking an item under its disclosure opens that label or folder for that account. "Possibly critical" is not a sidebar row: it opens from the Critical band's count line (03, REQ-TRI-39).

## Window chrome

- **Unified titlebar and toolbar.** A single 44 pt band in every density, as the inbox design frame draws it (13 keeps `toolbar.height` at 44 pt in Compact, Comfortable and Roomy, D96, D129); there is no separate title strip. In GPUI this is `TitlebarOptions { appears_transparent: true, traffic_light_position: Some(point(px(16.), px(15.))) }`, which centres the traffic lights in the band (as Mimestream and Apple Mail do on macOS 14 and later). GPUI reads `traffic_light_position` only when a window is created, which is why the band height never changes with density or text size.
- **The toolbar follows the inbox design frame (D129).** Traffic lights sit over the sidebar; the view title and its scope ("All accounts", or the account filter token) start over the list column and move with it; the right end holds the 320 pt search field (`fini.search`, `/` in 09), then Compose (`square-pen` icon, ⌘N) and Agent activity (`bot` icon). Thread actions are not toolbar buttons: the footer's key chips, the Message menu and the keys carry them.
  - **Title and scope:** the view title, then "All accounts" or the account filter token when a filter is active.
    - **Account filter token.** When the view is filtered to one account it shows that account's name in a `bg.badge` token with its colour dot and a `×` button, beside the view title (for example `Inbox  ● Deverge ×`). The token is 160 pt wide at most: a longer name ends in "…", and the dot and the `×` stay (D215). A filter to a subset of accounts shows one token for each. Clicking `×` clears the filter, as `fini.account.all` (`Cmd-0` in 09) does. Hovering the token shows the whole name and the address.
    - **Critical chip** (`chip.critical` in 13: `critical.text` count on `bg.critical.tint`, not a solid red fill), drawn as the Critical count on the sidebar's Inbox row (D129). It shows the number of unhandled Critical threads across every view and account, and is hidden when the number is zero. Clicking it shows the Critical band (03): in an inbox view (Inbox, Important, Other and its sub-views, Screener) the list scrolls to the top and focus moves to the band's first row; in any other view (Starred, Snoozed, Muted, Screened Out, a label or a search) Fini switches to Inbox, keeping the account filter, and focuses the band's first row. There is no separate Critical view (03 rejects a Critical tab).
- **The window title** (VoiceOver, Window menu, Mission Control) is `<View> — Fini`, for example `Inbox — Fini`. With an account filter it is `<View> · <names> — Fini`, for example `Inbox · Deverge — Fini` or `Inbox · Deverge, Personal — Fini`. A thread window uses the subject.
- **Dragging:** every empty toolbar region drags the window; double-click follows the system "double-click title bar to" setting (zoom or minimise).

## Columns and resizing

| Column | Default | Min | Max | Collapsible | Notes |
|---|---|---|---|---|---|
| Sidebar | 224 pt | 180 pt | 320 pt | Yes (`fini.view.sidebar`, `Ctrl-Cmd-S` in 09) | Views, Agent Drafts, Searches, then accounts with per-account folders/labels on disclosure |
| List | 600 pt | 300 pt | 720 pt | No | Virtualised; row height from APP density |
| Reader | flexible | 420 pt | none | Yes (`View › Reader › Off`) | Message body capped at 720 pt readable width, centred |

- Dividers are 1 pt `border.subtle` hairlines with an 8 pt invisible hit area. The pointer becomes a resize cursor. Double-clicking a divider restores that column's default width.
- Column widths persist per window and are restored at launch.
- **Narrowing the window** is handled in order:
  1. Below 224 + 600 + 420 + 2 = 1246 pt, the sidebar auto-collapses into a 52 pt icon rail (view icons with counts as badges).
  2. Below 52 + 300 + 420 = 772 pt, the layout switches to **stacked mode**: one pane at a time, as in Superhuman's list → thread. `Enter` opens and `Esc` goes back.
  3. Widening the window reverses each step. The person's explicit collapse choices are remembered separately from the automatic ones.
- **Reader position:** Right (default), Below (list on top at 40 %, reader below, for portrait or narrow displays), or Off (stacked mode at any width). With the reader Off on a window wide enough for three panes, the sidebar stays and the open thread fills the rest: toolbar "Thread" and a "view › sender" breadcrumb, a 976 pt content column centred in the pane (D140).

## Minimum sizes

| Window | Minimum | Default | Rationale |
|---|---|---|---|
| Main (viewer) | 640 × 480 pt | 1280 × 800 pt, centred on the active screen | 640 pt fits stacked mode with a 300 pt list and 340 pt of margins and toolbar |
| Thread window | 480 × 400 pt | 820 × 760 pt | Reader-only, 720 pt body plus padding |
| Compose window | 520 × 400 pt | 820 × 720 pt | The compose-new-message frame (D163); opens over the window it came from, cascading 24 pt |
| Settings | 900 × 480 pt (fixed width) | 900 × content height | macOS settings convention: fixed width, height per pane |

## Compose: window and inline

- **New message (`fini.compose`, `Cmd-N` in 09)** opens a separate compose window, cascading 24 pt from the last. Any number may be open. This matches Apple Mail and Mimestream, and it lets Patrick look things up in the main window while writing.
- **Reply, Reply All and Forward** open **inline** at the bottom of the reader, under the message being replied to, as Superhuman and Gmail do. `fini.compose.pop_out` (`Cmd-Shift-O` in 09, File › Open in Window) pops an inline draft out into a compose window with its content, cursor and attachments intact. Popping back in is not offered, to keep the draft-ownership rules simple.
- **Stacked mode:** an inline reply takes the full width of the stacked reader.
- **Full screen:** compose windows do not open a new Space. They appear as a centred 720 pt card over a 48 % scrim inside the full-screen window (`Compose — New Message` frame, card style), dismissed with `fini.compose.close` (`Esc` in 09). The card is not a window, so `⌘W` (`window.close`) does not dismiss it.
- **Closing:** closing a compose window or inline reply with content saves it as a Gmail draft, with no prompt (Mimestream behaviour). An empty draft is discarded silently. `fini.compose.discard` (`Cmd-Shift-Delete` in 09) discards a draft, with an undo toast that stays for the Settings value (default 5 s, matching REQ-TRI-26).
- Send, undo-send and signature rules are in CMP; the window only hosts them.

## Multiple windows

- **File › New Viewer Window** (`fini.window.new_viewer`, `Cmd-Alt-N` in 09) opens another main window with its own view, selection and column widths. It shares the account and sync state.
- **Open Thread in New Window** (`fini.open_in_window`, `Alt-Enter` in 09's List context, or double-click a row) opens a reader-only thread window. Triage keys work in it. After `E` (Done) the thread window closes, and focus returns to the window it came from.
- **No in-app tabs, and native window tabbing is disabled** (`NSWindow.allowsAutomaticWindowTabbing = false`). See Decisions.
- **Dock reopen:** closing the last window never quits Fini. A Dock click with no viewer showing brings a minimised one back, or reopens the last one closed as it was, also when Settings or a compose window is showing (REQ-WIN-26, D173).
- **State restoration:** on relaunch Fini restores every open viewer window, thread window and compose window: frame, view, selection and draft content (compose state comes from the local draft store, so this works even offline).

## Sync Activity

**Window › Sync Activity** (`fini.window.sync_activity`, `⌥⌘Y` in 09 and 11) opens one window that shows what sync is doing, so the person can see a stall without reading `fini.log`.

- **Placement:** it opens 36 pt down and right of the window it was invoked from, on that window's screen; with none, centred. It is a single window: invoking it again brings it forward. `⌘W` (and Escape) closes it.
- **Status, one block per account:** the state in words (Syncing, Up to date, Catching up, "Rate limited, retrying at hh:mm:ss", Offline, "Error: " followed by the provider's own message, or Needs sign-in); last successful sync (relative); next sync due; full-sync progress (messages fetched) while one runs; the outbox's pending count; and how many changes were set aside because the provider refused them. The source is the sync status the app already keeps per account.
- **Activity feed:** every event Fini logs at INFO and above, timestamped, newest at the bottom, in the monospaced face, warnings and errors in the warning and critical text colours. It follows new lines while scrolled to the bottom and stays put once the person scrolls up. It holds the last 2,000 lines and comes from the same subscriber and filter as the log file, redacted the same way (REQ-PLT-23): what the file gets, the window gets.
- **Copy** puts the status blocks and the feed on the clipboard as plain text.

## Full screen

- Native full screen (system, `Ctrl-Cmd-F` in 09's View table, or the green traffic light) uses the system animation and its own Space.
- In full screen the toolbar stays visible; it does not auto-hide, because the search field and the Critical chip must stay reachable. The footer stays as well.
- Thread windows opened in full screen appear as a card overlay (as compose does), not as a new Space.
- macOS 15 window tiling (Fill, Centre, halves) works because Fini uses standard NSWindow frames. Thread windows tile beside the main window for side-by-side reading.

## Footer: shortcut and status bar

The footer is 28 pt, coloured `bg.sidebar`, and on by default (View › Show Shortcut Bar, command `fini.view.shortcut_bar`, `Cmd-Alt-/` in 09). It has two halves:

- **Left, context shortcuts:** 4–7 key hints for the focused pane, read from the live keymap (KEY), so a rebound key shows its new binding. Sidebar, list, reader, compose and palette each have their own set. Hints are clickable and run the action.
- **Right, status:**
  - Sync state for all accounts (`⟳ 30 s` when healthy, `✓ synced 09:14`, `⚠ 1 account needs attention`).
  - The offline badge.
  - The last agent action from the MCP audit log ("Bob via MCP: labelled 3"), which opens Agent Activity when clicked.

## States

Every state has a frame in `Window — Empty, Loading, Offline States`. States never block the keyboard: triage keys stay live wherever a list is visible.

| State | Where | What the person sees | Keys |
|---|---|---|---|
| **No accounts** | Whole window | Centred onboarding card: "Add your first account", with Google, Microsoft and Other provider buttons (`Onboarding — Add Account` frame) | `⏎` adds Google |
| **Inbox zero** (an inbox view with no threads) | List | 03's empty state (REQ-TRI-30): the view name, "Nothing here", one line per account in view with its last successful sync time ("Personal synced 09:14 · Deverge synced 09:14"), and a line for any unhealthy account ("Client: sign-in expired"). Below them, a pointer to the next inbox view that has mail, with its go-to key from 09 ("Other has 48 · G O"). No illustration, no celebration. An empty Critical band collapses to "No critical mail" (REQ-TRI-31) | the pointer's go-to key |
| **Empty view** (Starred, Snoozed, Muted, Screened Out, a label, a saved search) | List | The same 03 content (view name, "Nothing here", per-account sync lines, unhealthy accounts), with no next-view pointer | none |
| **Nothing selected** | Reader | Neutral `bg.window` with the view's count, plus a hint built from the live keymap for `fini.next`/`fini.previous` and `fini.open` ("J/K to move · ⏎ to open" with 09's defaults) in `text.tertiary` | none |
| **First sync** | List | Skeleton rows (static, no shimmer, as *calm* requires) plus a per-account progress line: "Deverge: syncing 1,240 of 8,000" (messages loaded of the mailbox's total). The inbox loads first, then the last 90 days, a page at a time; older mail backfills in the background while new mail keeps arriving (`02-accounts-providers.md` REQ-PRV-42). Rows appear as they arrive, newest first | Triage works on loaded rows |
| **Loading more** | List bottom | A 24 pt spinner row, shown only after 300 ms | none |
| **Loading thread** | Reader | The header (from the list cache) renders at once; the body area shows a spinner after 300 ms | `Esc` |
| **Provider error** | Banner at top of list | `banner.warning` (13: `text.primary` and a `warning.text` icon on `bg.warning.tint`): "Gmail returned an error for Deverge (503). Retrying in 20 s." with Retry and Details buttons | `fini.sync_now` (`Cmd-Shift-N` in 09) retries now |
| **Rate limited** | Same `banner.warning` | "Gmail rate limit for Deverge: sync paused 60 s" | none |
| **Offline** | Footer badge plus a one-line list banner | "Offline: actions are queued and will sync when you're back." Cached mail stays readable; Done, Star and label changes apply locally and queue; Send queues to the outbox with a visible count | All triage keys |
| **Auth expired** | Account row in the sidebar (`⚠ auth`), plus a banner when that account's mail is in view | `banner.critical` (13: `text.primary` and a `critical.text` icon on `bg.critical.tint`): "Acme's sign-in expired. Press ⏎ to re-authenticate." The rest of the accounts keep syncing | `fini.reauth_account`: `R` or `⏎` on the focused banner (reached with `Ctrl-Tab`), `Shift-R` from the list or reader (09), or Mailbox › Account › Re-authenticate |
| **Account sync disabled** | Sidebar | Account row dimmed with the label "paused" | none |

## Calendar view

The calendar is read-only and covers every account (D178). Frames: calendar-agenda, calendar-event-detail and calendar-states (L+D).

- **Sidebar.** A CALENDAR section between the views and ACCOUNTS holds one row, Calendar, whose count is the number of invites still needing an answer, and under it the next meeting with how soon it starts ("Next · 10:30 Design review", "in 25 min · Google Meet").
- **Header.** The selected day as the title, a one-line summary (event count, next meeting), the account legend (one chip per account in its colour; a click hides or shows that account), ‹ Today › to move by day, and the view switcher Agenda, Week, Month. Week is REQ-WIN-34 and Month REQ-WIN-35.
- **Needs your answer.** A strip of the invites with no answer yet, oldest start first, each with Yes, Maybe and No (answered as in 06, D179).
- **Agenda list** (440 pt, left). Today and the next 30 days, grouped by day; all-day events first in each day; each event shows its time, a stripe in its account's colour, title, place or meeting service, and a tag for Maybe or Needs answer; past events today are dimmed; a now line marks the current time. A selected event uses the selection colour.
- **Day grid** (right). The selected day: an all-day band, then hour rows, events as blocks with a left stripe in the account colour, overlapping events side by side, an outlined block for an invite with no answer, and a now line with a dot.
- **Event detail.** Selecting an event replaces the day grid with the detail (frame calendar-event-detail): account and Read-only chips, title, time in the local zone and, when the organiser's zone differs, the time there; Join with the meeting link and a copy button; location; organiser; guests with each one's answer and a summary count; the user's answer as a Yes / Maybe / No switch with when it was given; the description; and links to the invite email and to the event in Google Calendar.
- **States** (frame calendar-states): nothing in the next 30 days; loading one account while the others show; offline, showing cached events with the time they were fetched and a count of answers waiting to be sent; and an account whose calendar is not connected, with Connect (D179's consent) and Hide.
- **Narrow window.** When the pane is under 900 pt wide the day grid hides and the agenda fills the pane, the answer strip stacks, and an event opens full width with ← Back.
- **Keys.** The footer shows Today, previous and next day, open event, and Yes, Maybe, No in a Calendar context. Their keys are 09's to assign (D29); the frames show the proposal T, ←, →, Return, Y, M, N.

## Focus and keyboard

- One pane has focus at a time, shown by the selected row using `bg.row.selected` (focused) or `bg.row.selected.inactive` (unfocused) from APP.
- `Ctrl-Tab` and `Ctrl-Shift-Tab` (`fini.focus_next_pane` / `fini.focus_previous_pane` in 09; Windows `F6` / `Shift+F6`) cycle focus between the visible panes: sidebar → list → reader → account banner when one is showing. `Esc` (`fini.back`) in the reader returns focus to the list.
- `Tab` / `Shift-Tab` in the list are 09's next/previous split (Important ↔ Other), and everywhere else `Tab` keeps its Full Keyboard Access meaning (09's conflict table). 10 binds neither.
- Focus never sits on an invisible pane; collapsing a pane moves its focus to the list.
- An HTML body rendered by an embedded web view (if the RDR spike chooses WKWebView) must hand single-key shortcuts back to GPUI. See Limitations.

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Default layout | Three-pane, with the reader collapsible to Superhuman stacked mode | Superhuman stacked only (wastes a wide display for skim-reading machine mail); three-pane only (loses the focused mode Patrick is used to) |
| Titlebar | Unified 44 pt toolbar with inset traffic lights, the same height in every density (D96) | Standard titlebar plus a separate toolbar (costs 28 pt and looks dated); fully custom chrome with drawn traffic lights (non-native, and breaks window tiling and full-screen behaviour) |
| Tabs | None; multiple windows instead | Native NSWindow tabs (GPUI does not expose a tab bar API, a tab per mailbox duplicates the sidebar, and threads are short-lived); in-app browser-style tabs (Superhuman has none, and it adds a second navigation model next to views) |
| Compose for new mail | Separate window | Inline-only like Superhuman (you cannot read and write at once on a large display); a sheet (modal, blocks triage) |
| Compose for replies | Inline, with pop-out | Always a window (loses thread context, more windows to manage) |
| Footer | Always-on shortcut and status bar | Shortcuts only in a `?` overlay (VISION requires "the footer always shows them"); status in the toolbar (crowds the toolbar) |
| Loading visuals | Static skeleton rows | Shimmer animation (motion with no information, against *calm*); a blocking full-window spinner (VISION: never a silent stall, and triage stays available) |
| Narrow windows | Auto-collapse in order (sidebar, then stacked) | A fixed large minimum size (breaks half-screen tiling on a 13" laptop) |
| Sidebar views | 03's views only, in 03's order (D36) | A top-level Critical view or "Feed" (03 rejects both: a tab can be ignored, and Feed is 03's Other › Marketing) |
| Critical chip | Scrolls to and focuses the Critical band; switches to Inbox from a non-inbox view | Opening a Critical view (none exists in 03) |
| Empty state | 03's content plus a next-view pointer | "All clear" with the time emptied (dropped the per-account sync lines that *fail visibly* depends on) |
| Calendar (D178) | A read-only Calendar view in the main window: agenda list beside a day grid, invites needing an answer on top; Week and Month in the same view | A separate calendar window (a second place to look); full editing (Fini would compete with Google Calendar and need write access it does not use) |
| Account filter display | A token beside the view title and in the window title | Sidebar highlight only (invisible when the sidebar is collapsed, and REQ-TRI-03 asks for the toolbar) |

## Limitations and how they are overcome

- **GPUI accessibility is immature.** VoiceOver support for custom-drawn GPUI views is limited compared with AppKit. Overcome: every interactive element is given an accessible role and label through GPUI's accessibility hooks as they land, and the list exposes the row's sender, subject, account and class as a single label. Until full support lands, the footer and menus (native NSMenu) give a complete keyboard path. This is tracked as a PLT risk.
- **A WKWebView reader would sit above the GPUI scene.** The command palette and popovers could not draw over it, and it would take keyboard focus. Overcome:
  - Overlays that intersect the reader temporarily snapshot the web view to an image and hide it.
  - A key-forwarding script returns unmodified keys to GPUI unless a text field inside the mail has focus.
  - Blitz avoids the problem entirely if the spike selects it.
- **Window frame autosave across multiple displays** can restore a window off-screen. Overcome: on restore, any frame not at least 50 % on a connected screen is moved to the main screen at its default size.
- **Full-screen apps cannot show a second window in the same Space** the way Fini needs for compose. Overcome: compose and thread views become in-window card overlays in full screen.
- **Window chrome cannot follow density at runtime.** GPUI fixes `traffic_light_position` at window creation. Overcome: the toolbar band is 44 pt in every density, so nothing needs to move (D96).
- **Windows has no unified titlebar API.** Overcome: on Windows, GPUI draws the 44 pt band itself, with the caption buttons on the right and the menu button on the left (see MNU Windows mapping). The column layout is identical.

## Requirements

- **REQ-WIN-01** The main window uses a single unified titlebar/toolbar band 44 pt tall in every density, with the traffic lights vertically centred in it.
  Acceptance: In Compact, Comfortable and Roomy, a screenshot of the main window shows no separate title strip, the band measures 44 pt, and the traffic lights' centre lies 22 ± 1 pt from the top edge; switching density at runtime leaves both unchanged.
- **REQ-WIN-02** The toolbar matches the inbox design frame (D129): the view title and its scope start over the list column; the 320 pt search field, Compose and Agent activity sit in that order at the right end; there are no thread action buttons in the toolbar.
  Acceptance: At 1440 pt the view title starts within 24 pt of the list's left edge, search (320 pt wide), Compose and Agents appear left to right with Agents within 24 pt of the right edge, and no thread action group is drawn; widening the sidebar by 76 pt moves the title 76 pt and leaves the search field in place.
- **REQ-WIN-03** The Critical chip shows the count of unhandled Critical-class threads across every view and account, and clicking it shows the Critical band: in an inbox view it scrolls to the band and focuses its first row; from any other view it switches to Inbox and does the same.
  Acceptance: With 2 Critical threads and Other › Marketing scrolled down, the Critical chip on the sidebar's Inbox row reads "2" in `critical.text` on `bg.critical.tint`; clicking it scrolls Marketing's list to the top with focus on the first Critical row. From Starred, clicking it opens Inbox with focus on the first Critical row.
- **REQ-WIN-04** Sidebar, list and reader columns use the default, minimum and maximum widths in the column table, resize by dragging the divider, and reset to the default on divider double-click.
  Acceptance: Dragging the sidebar divider stops at 180 pt and 320 pt; double-clicking it returns the sidebar to 224 pt.
- **REQ-WIN-05** Column widths, collapse state and reader position persist per window across relaunch.
  Acceptance: Set the list to 480 pt and the reader to Below, quit, relaunch: the same window reopens with list 480 pt and the reader below.
- **REQ-WIN-06** Narrowing the window collapses the sidebar to an icon rail below 1246 pt and switches to stacked single-pane mode below 772 pt, reversing as the window widens.
  Acceptance: Resizing from 1300 to 1000 pt shows the icon rail; resizing to 700 pt shows stacked mode, where `Enter` opens the thread full-width and `Esc` returns to the list.
- **REQ-WIN-07** The main window cannot be resized below 640 × 480 pt, compose windows below 520 × 400 pt, and thread windows below 480 × 400 pt.
  Acceptance: Dragging each window's corner inward stops at exactly those dimensions.
- **REQ-WIN-08** ⌘N opens a new compose window; Reply, Reply All and Forward open an inline composer in the reader; ⇧⌘O moves an inline draft into a compose window, keeping its content, cursor position and attachments.
  Acceptance: Start an inline reply with text and one attachment, press ⇧⌘O: a compose window opens with identical text, the cursor at the same offset, and the attachment present; the inline composer is gone.
- **REQ-WIN-09** Closing a compose window or inline reply that has content saves a Gmail draft without a confirmation prompt; closing an empty one discards it.
  Acceptance: Type one word in a new compose window and press ⌘W: no dialog appears, and the draft is visible in Gmail web's Drafts within one sync interval.
- **REQ-WIN-10** File › New Viewer Window opens an independent main window, and Open Thread in New Window (`fini.open_in_window`, `⌥⏎` in 09, or double-click a row) opens a reader-only thread window in which triage keys work.
  Acceptance: Open a thread window, press `E`: the thread is Done in Gmail, the thread window closes, and the originating window regains focus.
- **REQ-WIN-11** Fini disables native window tabbing and offers no in-app tabs.
  Acceptance: View › Show Tab Bar does not appear, and the Window menu has no Merge All Windows item.
- **REQ-WIN-12** In native full screen the toolbar and footer stay visible, and compose and thread windows open as centred card overlays inside the full-screen window rather than in new Spaces.
  Acceptance: In full screen, ⌘N shows a 720 pt compose card over a scrim in the same Space, and Mission Control shows no additional Space.
- **REQ-WIN-13** The footer shows 4–9 shortcut hints for the focused pane, each a keycap and a label, read from the live keymap, and the hints update when focus moves or a binding changes. In the list they are the design frame's: Done, Star, Reply, Reply all, Forward, Compose, Headers, Search, Commands (D135).
  Acceptance: Rebind Done from `E` to `Y` in Settings › Keyboard: the list footer immediately shows "Y Done"; focusing compose replaces the hints with compose ones.
- **REQ-WIN-14** The footer's right side shows aggregate sync state ("3 accounts synced"), the offline badge, and, when the MCP server is on, how many agents are connected; the sidebar's AGENTS card shows each agent's latest activity and a "Review N agent actions" link that opens Agent Activity (D135).
  Acceptance: After an MCP client labels 3 messages, the footer reads "MCP: 1 agent connected" and the AGENTS card reads "<client> via MCP" with that activity within 2 s, and clicking its review link opens the Agents — Activity & Audit Log view.
- **REQ-WIN-15** First sync shows static skeleton rows and per-account progress counts, and loaded rows are triageable before sync completes. Inbox rows show after the first page, before older mail loads.
  Acceptance: During a fresh sync of an 8,000-message account, the first inbox rows show within 5 s, the progress line ("syncing N of 8,000") updates at least every 2 s, and pressing `E` on a loaded row marks it Done.
- **REQ-WIN-16** When the network is unavailable, an offline badge and banner appear within 5 s, cached mail stays readable, and triage actions apply locally and are queued. Mailbox › Go Offline holds only what is sent, so it does not say "offline": the banner reads "Sending is paused. Messages wait in the Outbox until you choose Go Online.", the footer reads "Sending paused", and an empty list keeps its usual card.
  Acceptance: Turn Wi-Fi off, press `E` on three threads: they leave the list, the footer shows "Offline · 3 queued", and after reconnecting all three are archived in Gmail within one sync interval.
- **REQ-WIN-17** An account whose token has expired shows `⚠ auth` on its sidebar row and a banner over its mail that re-authenticates on `⏎`, while other accounts keep syncing.
  Acceptance: Revoke the Acme token at myaccount.google.com: within one sync interval the Acme row shows `⚠ auth`, other accounts' last-sync times keep advancing, and `⏎` on the banner opens the OAuth flow.
- **REQ-WIN-18** Provider errors and rate limits show a non-blocking banner with the account, the HTTP status or reason, and an automatic retry countdown. When the fault is Fini's own, the banner does not name the provider: "Fini couldn't sync <address>. It will try again by itself." It goes away after the account's next sync that works (D214).
  Acceptance: Injecting a 503 from the Gmail mock shows "Gmail returned an error for <account> (503). Retrying in N s", and the list stays scrollable and triageable.
- **REQ-WIN-19** An empty inbox view shows 03's empty state (view name, "Nothing here", the last successful sync time for each account in view, and any unhealthy account) plus a pointer to the next inbox view with mail and its go-to key from the live keymap; other empty views show the same without the pointer.
  - Drawn as the centred card of window-empty-loading-offline-states (D149): auth expired, loading, offline or clear, with these lines under it.
  Acceptance: With accounts Personal and Deverge in view and Client's token revoked, clearing Important while Other has 48 threads shows "Important", "Nothing here", "Personal synced <time>", "Deverge synced <time>", "Client: sign-in expired" and "Other has 48 · G O", and no illustration; pressing `G O` opens Other. Clearing Starred shows the same lines without the pointer.
- **REQ-WIN-20** On relaunch Fini restores every open viewer, thread and compose window with its frame, view, selection and draft content, and moves any window frame that is less than 50 % on-screen onto the main display. If the last start ended while its first conversation was being opened, Fini opens the windows with nothing selected and without the thread windows, once. The words of a draft leave `windows.json` once its window is open, unless no other file has them; only this user can read the file (decisions.md D264).
  Acceptance: With two viewers and one compose window open, quit, relaunch: all three reappear with the same content; after unplugging the external display, the windows that were on it open on the built-in display.
- **REQ-WIN-21** `Ctrl-Tab` and `Ctrl-Shift-Tab` (Windows `F6` / `Shift+F6`; commands `fini.focus_next_pane` and `fini.focus_previous_pane` in 09) cycle focus between the visible panes, and the focused pane's selection uses the focused selection colour while the others use the inactive colour; `Tab` in the list remains 09's next split.
  Acceptance: Pressing `Ctrl-Tab` from the list moves focus to the reader (on Windows, `F6` does the same), and the list row's background changes from `bg.row.selected` to `bg.row.selected.inactive`; pressing `Tab` in the list moves from Important to Other and leaves focus in the list.
- **REQ-WIN-22** The sidebar lists 03's views in 03's order (Inbox, Important, Other, Other › Notifications, Other › Marketing, Screener, Agent drafts, Starred, Sent, Snoozed when shipped, Muted), then a Searches section once a search is saved, then accounts, each with a disclosure that reveals its provider folders and labels. The sidebar is the only navigation: its lit row names the list shown, together with the lit row of the account it is filtered to (D212), and the bar over a mail list only filters it, All or Unread (D169). Screened Out is the Screener's Blocked tab, not a sidebar row; its Go command still opens it (D136). Sent lists the mail sent from every account in view, has no count, and is lit while its list is shown (D172).
  Acceptance: With one saved search and three accounts, the sidebar rows read in that order with no "Critical", "Notifications" (top-level) or "Feed" row; expanding Deverge shows Drafts, Sent, All Mail, Spam, Trash and its labels, and clicking Deverge's Sent opens Deverge's Sent mail; a click on Deverge's name shows only Deverge's mail, marks Deverge's row and opens no folders; the Sent row under Starred shows no count, and clicking it lights it and lists the sent mail of every account.
- **REQ-WIN-25** The sidebar shows no shortcut keys until `⌘` is held on its own for 400 ms; then each row's count slot shows the keymap's key for that row (its Go menu item's key), and releasing `⌘`, pressing any key while it is down, or the window losing focus hides them, with no row or label changing position or size between the two states (D161).
  Acceptance: In the inbox frame's mail, the sidebar reads "Other 2" with no "G O"; hold `⌘` for 300 ms: unchanged; at 400 ms Other reads "Other G O", Screener "Screener G Y" and Personal "Personal ⌘1", every row and label where it was; release `⌘`: "Other 2" again at once. Press `⌘1` within 400 ms and keep holding `⌘`: no hints. With hints showing, `⌘-Tab` away: none when the window is next seen.
- **REQ-WIN-23** When the current view is filtered to one or more accounts, the list segment of the toolbar shows each account's name and colour dot in a token with a `×` button beside the view title (D215), the window title includes the names, and clicking `×` clears the filter.
  Acceptance: With three accounts and Deverge at position 2, pressing `⌘2` (`fini.account.n` in 09) in Inbox shows `● Deverge ×` beside "Inbox" and the window title "Inbox · Deverge — Fini"; clicking `×` shows all three accounts' threads, removes the token, and the title returns to "Inbox — Fini". A name too long for the token ends in "…" and leaves the `×` where it can be clicked, also in a narrow window.
- **REQ-WIN-24** Window › Sync Activity (`fini.window.sync_activity`, `⌥⌘Y`) opens a single window beside the window it was invoked from, showing one status block per account (state in words, last and next sync, full-sync progress, outbox pending, changes set aside) above a live feed of every event Fini logs at INFO and above (the last 2,000, the same lines and redaction as the log file), with a Copy button that puts both on the clipboard; `⌘W` closes it.
  Acceptance: With one account up to date and one rate limited until 13:03:34, pressing `⌥⌘Y` in a viewer opens Sync Activity 36 pt down and right of it, showing "Up to date" and "Rate limited, retrying at 13:03:34"; a warning fini-gmail logs appears in the feed and in `fini.log`; an account in error shows "Error: 400 Invalid request"; Copy puts the blocks and the feed on the clipboard; a second `⌥⌘Y` opens no second window; `⌘W` closes it.
- **REQ-WIN-26** Closing the last window leaves Fini running, with sync, the send ticker and the update check carrying on; a Dock click with no window showing then reopens the viewer on the running hub, at the last viewer's frame, with its view, account filter and selection, and a Dock click with no window showing and a viewer minimised or hidden (`⌘H`) brings it back and opens no second one (D173). With only other windows showing (Settings, a compose or thread window) and every viewer closed or minimised, a Dock click brings one back too; with a viewer showing, it leaves the front as it was. A notification click with no viewer open opens one on that mail. The log gets one line, with the reason and nothing about the mail, each time a viewer is opened, closed, hidden, restored or brought forward.
  Acceptance: `⌘W` on the only viewer leaves no window and Fini running; a Dock click opens exactly one viewer at the frame it closed at, showing the view, filter and selected thread it had, with no sign-in prompt and no second sync; a second Dock click opens no second viewer; with the viewer minimised, a Dock click restores it; `⌘W` on a thread or compose window still closes only that window.
- **REQ-WIN-27** (Milestone: calendar stages, D178.) The sidebar has a CALENDAR section between the views and ACCOUNTS with a Calendar row whose count is the number of invites with no answer and, beneath it, the next timed event with its start time and how soon it starts; the section is absent when no account's calendar is on or Settings › Calendar › Show Calendar in the sidebar is off, and a Calendar view that is open then goes back to the Inbox. A click on the next event opens the view with it chosen. The count is of the invites on the user's own calendars, a repeating meeting once.
  Acceptance: With two fixture invites unanswered and an accepted event at 10:30, at 10:05 the Calendar row shows 2 and the line under it reads "Next · 10:30" with the event's title and "in 25 min"; turning every account's calendar off in Settings removes the section.
- **REQ-WIN-28** (Milestone: calendar stages, D178.) The Calendar view shows, as frame calendar-agenda draws it, the selected day's header with the account legend, ‹ Today › and the Agenda / Week / Month switcher, a Needs your answer strip, an agenda list of today and the next 30 days and the selected day's grid with an all-day band, hour rows, overlapping events side by side and a now line, every event marked with its account's colour. The list has all these days from the first look, whatever day is chosen, and leaves out days without events (D209). The view has no past days (D204): of each account whose calendar is on, the primary calendar and the others ticked in Google Calendar, shared ones too, but none that shares only free or busy. Today and the next 7 days are read every 5 minutes, the later days and the list of calendars every hour and the later days again after midnight, with meeting reminders on or off. What was read is kept in the encrypted store, one row for each calendar and range, and a read that brings a change replaces its row; loading, comparing and storing them never holds up the window; a calendar no longer listed loses its rows. One calendar that Google refuses keeps its events and does not stop the others; when that is the first read after midnight, its later days wait too, so that no day falls between the two. Working locations and cancelled events are left out. An event that the next 7 days and the later days both hold shows once; one across midnight is on each day it touches; one of 24 hours or more is in the all-day band. The days are worked out beside the window, and again only when an event, an account, the zone, the date or a setting of the view changed; opening the view, changing the day and the arrow keys work out no more than what is shown. The view has no conversation: no mail command acts in it (D206).
  Acceptance: On a fixture of three accounts with two overlapping events at 10:30 and 11:00, the day grid draws them side by side in their accounts' colours, the agenda lists both under Today, an all-day event appears in the all-day band and first in the day's agenda group, clicking an account chip hides that account's events in both, and Month cannot be selected.
- **REQ-WIN-29** (Milestone: calendar stages, D178.) The arrow keys select an event and keep the day grid; a click or `⏎` opens its read-only detail in the grid's place, as frame calendar-event-detail draws it: local time and, when a clock there differs, the time in the event's own zone; meeting link with Join; location; organiser; guests with their answers; the user's answer as Yes / Maybe / No; description; and links to the invite email and to Google Calendar. `Esc` goes back to the grid, and an open detail follows the arrow keys. A strip button answers a whole repeating meeting; in the detail an answer is to that date only, and the line says so. `Y`, `M` and `N` answer the chosen event, on that date, only while it is an invite with no answer; changing an answer takes a click (D204). An answer starts only at such a click or key: no palette entry, menu item or MCP tool gives one. Answers are offered on the primary calendar and not on the user's own events. The description is plain text, only its `https` links open, and nothing remote loads. The link to the invite email is there once Fini has found that mail (D208).
  Acceptance: A fixture event organised in `Asia/Tokyo` shows the Melbourne time and the Tokyo time; its six guests show their fixture answers with a matching summary count; Open the invite email opens the message whose `UID` matches; changing the answer switch issues the same patch as REQ-ATT-23.
- **REQ-WIN-30** (Milestone: calendar stages, D178.) The Calendar view shows the empty, loading, offline and not-connected states as frame calendar-states draws them; offline it shows cached events with their fetch time and queues answers, which are sent in order on reconnecting. A waiting answer is kept in the encrypted store, shown where it was given and counted, and can be taken back or replaced; only the last one goes. Before it is sent Fini reads the event again: if it has begun, was moved or cancelled, or was answered somewhere else, nothing is sent and Fini says why. Turning the calendar off drops what waits. The loading state counts what has come ("Fetched 42 events"), and Retry has no key (D204; the frame's texts differ). While other accounts have events, the state is one bar above the agenda list, with an icon, a short text and its button: "You're offline · events as of 9:58 am" and Retry. An error's reason wraps in it and is never cut, and the bar moves neither the list nor a chosen event that is in sight. "As of" names the day when it is not today. Retry shows that Fini is trying and, when that ends without success, when it tried; while Google asks Fini to wait, the time of the next try stands in its place. The footer says that the calendars are offline and as of when, or how many could not be read. What comes first is in D206.
  Acceptance: With the network cut, the view shows the cached events and "Showing events as of" the last fetch; Yes on an invite shows "1 waiting" and makes no request; restoring the network sends one patch and clears the count. An account without the calendar grant shows the not-connected panel with Connect.
- **REQ-WIN-31** (Milestone: calendar stages, D178.) When the Calendar pane is under 900 pt wide the day grid is hidden, the agenda fills the pane, the answer strip shows one invite and "+ N more", which opens the rest one per row, and an event opens full width with ← Back. A menu in the header chooses Agenda, Week or Month there; Escape or a click outside closes it, and such a click in the calendar does nothing else. Week and Month show their days as rows of numbers with a dot for each account that has events, and the chosen day's events in a list below, as frame calendar-week-month-states draws them: a click on a day changes the list and does not open the day, a day that was not read has a "?" and its list says "Not read yet", and Back from an event opened there returns to the week or month at once.
  Acceptance: Narrowing the window until the pane is 899 pt hides the day grid and shows the agenda full width; opening an event shows its detail full width with Back, and Back returns to the agenda at the same scroll position; at 900 pt the grid returns. In Month at that width a click on 10 December lists its three events, and Back from one of them shows December 2026 with the same list.
- **REQ-WIN-32** (Milestone: calendar stages, D178.) The calendar never creates, edits, moves or deletes an event: the day grid accepts no drag or double-click to create, no command or menu item makes or changes an event, and no calendar data or tool is offered over MCP.
  Acceptance: Dragging on the day grid and double-clicking an empty hour change nothing and make no API call; the command palette and menus list no new-event or edit-event command; the MCP tool list contains no calendar tool.
- **REQ-WIN-33** (Milestone: calendar stages, D210.) The days that Week and Month show beyond the agenda's are read one calendar month at a time, from the start of last month to the end of the third month after this one, in the Mac's time zone, and only while one of a month's days is on screen. They are kept in the encrypted store without guests, descriptions or meeting links (D211), and neither remind nor count in the sidebar or the Needs your answer strip. A month that could not be read is told apart from one without events. An answer the user gives shows in them at once, and a read that began before it, of a month or of one event, does not undo it. A month's events are deleted when it leaves the range, without a connection too, and with the calendar or the account.
  Acceptance: With no month on screen no month is read; with one on screen it is read once an hour; a request for a month names no guest's address, description or meeting link and none is stored; at the first pass on the 1st, offline, the month before last is gone from the store; an unanswered invite in two months changes neither the count nor the reminders.
- **REQ-WIN-34** (Milestone: calendar stages, D210.) Week shows seven days beside each other, as frame calendar-week draws it, from the day chosen in Settings › Calendar › Week starts on: all-day events in a band across their days, the others at their time on the clock, the past dimmed and the time now in today's column. ←/→ and ‹ › go a week back or on and stop at the ends of the range; T goes to this week; ↑/↓ choose the week's events in the order of time; ↵ or a click opens one in Agenda with its detail, and a click on a day's name opens that day there. Agenda then lists that day too when it is not one of its own, and Back returns to the week, as Escape does once the detail is closed. A day outside the range, and one that was not read, are shaded; one that was not read says so and is not counted as free. An opened event of a month asks Google for its guests, description and link, which are held in memory until its detail closes. Until they come, and without a connection, the detail says what is missing; an event that Google no longer has says so and cannot be answered.
  Acceptance: On the frame's fixture the week has 14 events; an event of Monday opens in Agenda under Monday 21 December and Back shows 21 – 27 December again; the arrows stop at the weeks of last month's first day and of the last day of the third month ahead; an event at 10:00 on the day the clocks change stands where 10:00 is on the other days; a week whose month Google refused says "not read yet", not "No events"; Yes to an invite in two months is sent with the user's own address, read from Google at that moment.
- **REQ-WIN-35** (Milestone: calendar stages, D210.) Month shows a calendar month in whole weeks, as frame calendar-month draws it, with the days of the months beside it shaded and their events shown. A day shows its all-day events first and as many as its height has room for, then "+ N more", which opens a card with all of the day's events and a link to the day in Agenda; Escape, ✕ or a click outside closes the card. Such a click on the days does nothing else; one on the header or the sidebar also does what it says there. ←/→ and ‹ › go a month back or on and stop at the ends of the range; T goes to this month; ↑/↓ choose the events on screen in the order of time, open the card for one behind "+ N more" and close it when they leave the day. Choosing an event of a month beside it does not turn the page. A click on an event opens it in Agenda, a click on a day's number opens the day there, and Back returns to the month, as in Week. The summary line counts the month's own events; a month or day that was not read says so and is not counted as free. A click on empty space does nothing.
  Acceptance: On the frame's fixture December 2026 has 42 events and 22 December shows three and "+ 4 more"; that opens a card with seven events; ↓ from the last event shown opens it, and closes it on the 23rd; the arrows stop at November and March; a window 1,500 pt high shows all seven events of the 22nd without a card.

## Cross-file dependencies

| File | What 10 needs |
|---|---|
| 09 | Done in 09's final table: `fini.open_in_window` (`Alt-Enter`), `fini.window.new_viewer` (`Cmd-Alt-N`), `fini.view.shortcut_bar` (`Cmd-Alt-/`), pane focus on `Ctrl-Tab` / `Ctrl-Shift-Tab`, and a go-to chord for every inbox view. Still open: 09 has no command for Screened Out (`fini.go_to.screened_out`), so that view opens from the sidebar and the palette only. |
| 13 | Done in this revision: `toolbar.height` 44 pt in every density (D96, D129); `chip.critical`, `banner.critical`, `banner.warning`. |

## References

- Apple HIG, Windows: https://developer.apple.com/design/human-interface-guidelines/windows
- Apple HIG, Toolbars: https://developer.apple.com/design/human-interface-guidelines/toolbars
- Apple HIG, Sidebars: https://developer.apple.com/design/human-interface-guidelines/sidebars
- Apple HIG, Split views: https://developer.apple.com/design/human-interface-guidelines/split-views
- Apple HIG, Going full screen: https://developer.apple.com/design/human-interface-guidelines/going-full-screen
- GPUI `TitlebarOptions` and `WindowOptions` (Zed repository): https://github.com/zed-industries/zed/tree/main/crates/gpui
- Mimestream (unified toolbar, three-pane, compose windows): https://mimestream.com
- Superhuman (stacked list → thread, inline reply, footer hints): https://superhuman.com
- Apple Mail User Guide (viewer windows, reader positions): https://support.apple.com/guide/mail/welcome/mac
- Linear (single-key navigation feel, calm empty states): https://linear.app
