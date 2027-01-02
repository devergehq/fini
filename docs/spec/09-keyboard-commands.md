# 09 — Keyboard and commands (KEY)

The complete default binding table, contexts and their fallback rules, chords, the command palette (`Cmd-K`), the shortcut overlay (`?`), the user keymap file, keymap presets, the Windows mapping, and the script that checks all of it.

**This file is the single source of truth for every key binding (decisions.md D29).** Other spec files name commands and may quote a key for readability, but where they disagree with the table below, this file wins, and the section *Changes other files must make* lists every edit that brings them into line.

Related: triage semantics in `03-inbox-triage.md` (TRI), compose behaviour in `05-compose.md` (CMP), attachments in `06-attachments.md` (ATT), menu items that carry these shortcuts in `11-menus.md` (MNU), the Keyboard settings pane in `12-settings.md` (SET), the footer key hints in `10-window-layout.md` (WIN).

## Context

"Keyboard first, mouse possible" is a VISION principle, and keyboard-everything is the first thing Patrick named as what Superhuman got right. He used Superhuman for years, so its single-letter keys are muscle memory: `E` done, `C` compose, `R`/`A`/`F`, `J`/`K`, `G` chords, `Shift-M` mute. He also lives in macOS apps and in Allele, Zed and Linear, which all use a `Cmd-K` palette and a JSON keymap. The keyboard layer has to:

1. Make triage single keystrokes (`E`, `S`, `J`/`K`) with no modifier.
2. Keep every standard macOS shortcut working as a Mac user expects (`Cmd-W`, `Cmd-,`, `Cmd-Z`, `Cmd-F`), and never steal a system shortcut.
3. Put every action, including those with no key, one `Cmd-K` away.
4. Be rebindable in a plain file, in the same format GPUI apps (Zed, Allele) already use.
5. Map to Windows mechanically, with a short, explicit, tested list of exceptions.

## Model

**Commands.** Every user action is a named command (`fini.done`, `fini.reply_all`, `fini.go_to.inbox`). Menus (MNU), the palette, toolbar buttons, the keymap and the `core` actions all refer to the same command names. A command has a title, aliases (search synonyms), a category, and an *enabled-when* predicate. A key whose command is not enabled does nothing and is not passed to any other binding.

**Contexts and fallback.** A binding applies in one context. Contexts form a tree. When a key is pressed, Fini looks for a binding in the focused context, then in its parent, and so on up to `Global`; the first match wins. **An unbound key in an inner context therefore falls back to its parent** (for example, `J` in `Screener` is List's Next thread). One exception overrides the walk: a binding with no `Cmd`/`Ctrl`/`Alt` modifier that types a character (letters, digits, `#`, `!`, `?`, `/`, `;`, `:`, `Space`, with or without `Shift`) is never resolved while a text context (`T` below) has focus, even through fallback, so typing an `e` in a reply never marks anything done.

<!-- contexts:begin -->
| Context | Parent | Text | Active when |
|---|---|---|---|
| `Global` | — | no | always, at the root of every window |
| `Mail` | `Global` | no | the main window's thread list or reader has focus (bindings shared by both) |
| `List` | `Mail` | no | the thread list has focus |
| `Screener` | `List` | no | the Screener view (TRI) is shown in the list |
| `AgentDrafts` | `List` | no | the Agent Drafts queue is shown in the list |
| `AgentDraftEdit` | `Global` | yes | an agent draft is being edited in place in the queue (`I`); it is not a composer and has no Send binding |
| `AttachmentLibrary` | `List` | no | the attachment library view (ATT) is shown in the list |
| `Calendar` | `Mail` | no | the Calendar view is shown (WIN REQ-WIN-28) |
| `Reader` | `Mail` | no | the reading pane has focus |
| `AttachmentStrip` | `Reader` | no | an attachment chip in a message card has focus (ATT) |
| `Banner` | `Global` | no | an account banner (for example "sign-in expired") has keyboard focus |
| `Compose` | `Global` | no | a composer (inline or window) has focus, outside its text fields |
| `ComposeText` | `Compose` | yes | the compose body, subject or a recipient field has focus |
| `Autocomplete` | `ComposeText` | yes | the recipient suggestion list is open |
| `QuoteBlock` | `Compose` | no | the collapsed quote block in a composer has focus (CMP REQ-CMP-20) |
| `SearchText` | `Global` | yes | the search box has focus |
| `FindText` | `Global` | yes | the field of the reader's Find bar has focus (SRC REQ-SRC-13) |
| `TextInput` | `Global` | yes | any other editable field (settings, label picker, dialogs) |
| `Palette` | `Global` | yes | the command palette or the list of Label… and Move to… (REQ-TRI-51, REQ-TRI-52) is open (its query field has focus) |
| `Overlay` | `Global` | no | the shortcut overlay is open |
<!-- contexts:end -->

An inline composer sits inside the reader on screen, but in the keymap its parent is `Global`, not `Reader`. Fini implements this with a `!Compose` predicate on every `Mail`, `List` and `Reader` binding, so `Cmd-P` (Print) or `Cmd-Shift-I` (Load images) never reach the thread from inside a reply.

**Notation.** The binding table uses GPUI keystroke syntax, the same as `keymap.json`: `cmd`, `alt` (⌥ Option), `ctrl`, `shift`; `g i` is a chord (press `G`, release, then `I`); `cmd-[1-9]` stands for nine rows. Character keys (`#`, `!`, `?`, `/`, `;`, `:`) bind by the character produced, not the physical key (REQ-KEY-18). In prose, `Cmd-Shift-Z` and `⇧⌘Z` mean the same thing.

## Default binding table (`fini` preset)

One row per keystroke. **W** is the Windows rule: `=` the Windows key is the mechanical translation (`cmd`→`ctrl`, `alt`→`alt`, no modifier unchanged); `×` an explicit exception, explained under *Windows mapping*. `—` means no default binding on that platform. **Source:** SH Superhuman, AM Apple Mail, MS Mimestream, VIS VISION.md, macOS system or Cocoa standard, Win Windows convention, New Fini's own, D*n* a decision in `decisions.md`.

<!-- keymap:begin -->
| Context | Command | Action | macOS | Windows | W | Source |
|---|---|---|---|---|---|---|
| Global | `fini.palette` | Command palette | `cmd-k` | `ctrl-k` | = | SH, Linear |
| Global | `fini.compose` | New message | `cmd-n` | `ctrl-n` | = | AM, macOS |
| Global | `fini.reply` | Reply | `cmd-r` | `ctrl-r` | = | AM |
| Global | `fini.reply_all` | Reply all | `cmd-shift-r` | `ctrl-shift-r` | = | AM |
| Global | `fini.forward` | Forward | `cmd-shift-f` | `ctrl-shift-f` | = | AM |
| Global | `fini.undo` | Undo last action (one stack: triage, send, discard) | `cmd-z` | `ctrl-z` | = | macOS |
| Global | `fini.redo` | Redo | `cmd-shift-z` | `ctrl-shift-z` | = | macOS |
| Global | `fini.redo` | Redo (Windows convention) | — | `ctrl-y` | × | Win |
| Global | `fini.search` | Focus search | `cmd-alt-f` | `ctrl-e` | × | AM; Outlook |
| Global | `fini.view.raw_source` | Raw source | `cmd-alt-u` | `ctrl-u` | × | AM; browser view-source |
| Global | `fini.view.sidebar` | Show / hide sidebar | `ctrl-cmd-s` | `ctrl-shift-e` | × | macOS; D78 |
| Global | `window.full_screen` | Enter / exit full screen | `ctrl-cmd-f` | `f11` | × | macOS; Win |
| Global | `fini.view.zoom_in` | Make text bigger | `cmd-=` | `ctrl-=` | = | macOS |
| Global | `fini.view.zoom_out` | Make text smaller | `cmd--` | `ctrl--` | = | macOS |
| Global | `fini.view.zoom_reset` | Actual size | `cmd-alt-0` | `ctrl-shift-backspace` | × | D23; D78 |
| Global | `fini.view.shortcut_bar` | Show / hide shortcut bar (footer) | `cmd-alt-/` | — | × | MNU |
| Global | `fini.shortcuts` | Keyboard shortcuts overlay (Help menu) | `cmd-/` | `ctrl-/` | = | MNU |
| Global | `fini.settings` | Settings | `cmd-,` | `ctrl-,` | = | macOS |
| Global | `fini.sync_now` | Sync all accounts | `cmd-shift-n` | `f9` | × | AM; Outlook |
| Global | `fini.window.new_viewer` | New viewer window | `cmd-alt-n` | `ctrl-shift-n` | × | MNU |
| Global | `fini.account.all` | Unified view (all accounts) | `cmd-0` | `ctrl-0` | = | D23 |
| Global | `fini.account.n` | Filter to account 1–9 (sidebar order) | `cmd-[1-9]` | `ctrl-[1-9]` | = | D23, D74 |
| Global | `fini.account.next` | Next account | `cmd-alt-right` | `ctrl-pagedown` | × | New; Win tab-switch |
| Global | `fini.account.previous` | Previous account | `cmd-alt-left` | `ctrl-pageup` | × | New; Win tab-switch |
| Global | `fini.focus_next_pane` | Focus next pane (sidebar, list, reader) | `ctrl-tab` | `f6` | × | New; Win |
| Global | `fini.focus_previous_pane` | Focus previous pane | `ctrl-shift-tab` | `shift-f6` | × | New; Win |
| Global | `fini.history.back` | Back (navigation history) | `cmd-[` | `alt-left` | × | MNU; Win browser |
| Global | `fini.history.forward` | Forward (navigation history) | `cmd-]` | `alt-right` | × | MNU; Win browser |
| Global | `agents.toggle_pause` | Pause all agents / resume (REQ-SEC-24) | `cmd-shift-.` | `ctrl-shift-.` | = | D79 |
| Global | `fini.window.agent_activity` | Agent Activity window | `cmd-alt-a` | — | × | MNU |
| Global | `fini.window.sync_activity` | Sync Activity window | `cmd-alt-y` | — | × | MNU |
| Global | `window.close` | Close window (a compose window keeps its draft) | `cmd-w` | `ctrl-w` | = | macOS |
| Global | `window.close_all` | Close all windows | `cmd-alt-w` | — | × | macOS |
| Global | `window.minimize` | Minimise | `cmd-m` | — | × | macOS; Win uses `Win+↓` |
| Global | `window.minimize_all` | Minimise all | `cmd-alt-m` | — | × | macOS |
| Global | `app.hide` | Hide Fini | `cmd-h` | — | × | macOS |
| Global | `app.hide_others` | Hide others | `cmd-alt-h` | — | × | macOS |
| Global | `app.quit` | Quit | `cmd-q` | `ctrl-q` | = | macOS |
| Global | `app.quit_keep_windows` | Quit and keep windows | `cmd-alt-q` | — | × | macOS |
| Mail | `fini.next` | Next thread | `j` | `j` | = | SH |
| Mail | `fini.next` | Next thread | `down` | `down` | = | SH |
| Mail | `fini.previous` | Previous thread | `k` | `k` | = | SH |
| Mail | `fini.previous` | Previous thread | `up` | `up` | = | SH |
| Mail | `fini.back` | Back to list / close panel | `escape` | `escape` | = | SH |
| Mail | `fini.done` | Done (remove `INBOX`) | `e` | `e` | = | SH, VIS |
| Mail | `fini.undone` | Move back to inbox | `shift-e` | `shift-e` | = | SH |
| Mail | `fini.star` | Star / unstar | `s` | `s` | = | SH, VIS |
| Mail | `fini.star` | Star / unstar (menu) | `cmd-alt-s` | — | × | MNU |
| Mail | `fini.undo` | Undo last action | `u` | `u` | = | VIS, D2 |
| Mail | `fini.toggle_read` | Mark read / unread | `shift-u` | `shift-u` | = | ≠SH |
| Mail | `fini.toggle_read` | Mark read / unread (menu) | `cmd-shift-u` | `ctrl-shift-u` | = | AM |
| Mail | `fini.snooze` | Snooze *(Later)* | `z` | `z` | = | VIS |
| Mail | `fini.mute` | Mute / unmute thread | `shift-m` | `shift-m` | = | SH, D70 |
| Mail | `fini.label` | Apply label | `l` | `l` | = | SH |
| Mail | `fini.move` | Move (label, then Done) | `v` | `v` | = | SH |
| Mail | `fini.trash` | Move to Trash | `#` | `#` | = | SH |
| Mail | `fini.trash` | Move to Trash (menu) | `cmd-delete` | `ctrl-delete` | = | AM |
| Mail | `fini.spam` | Report spam | `!` | `!` | = | SH |
| Mail | `fini.spam` | Report spam (menu) | `cmd-shift-j` | `ctrl-shift-j` | = | AM |
| Mail | `fini.classify.critical` | Classify as Critical | `shift-c 1` | `shift-c 1` | = | D72 |
| Mail | `fini.classify.important` | Classify as Important | `shift-c 2` | `shift-c 2` | = | D72 |
| Mail | `fini.classify.notification` | Classify as Notification | `shift-c 3` | `shift-c 3` | = | D72 |
| Mail | `fini.classify.marketing` | Classify as Marketing | `shift-c 4` | `shift-c 4` | = | D72 |
| Mail | `fini.classify.sender` | Apply this thread's class to all future mail from the sender or List-Id | `shift-c s` | `shift-c s` | = | D72 |
| Mail | `fini.compose` | New message | `c` | `c` | = | SH |
| Mail | `fini.reply` | Reply | `r` | `r` | = | SH |
| Mail | `fini.reply_all` | Reply all | `a` | `a` | = | SH |
| Mail | `fini.forward` | Forward | `f` | `f` | = | SH |
| Mail | `fini.view.metadata` | Metadata panel (headers, auth results) | `h` | `h` | = | VIS, D2 |
| Mail | `fini.view.metadata` | Metadata panel (menu) | `cmd-alt-i` | — | × | MNU |
| Mail | `fini.search` | Focus search | `/` | `/` | = | SH |
| Mail | `fini.shortcuts` | Shortcut overlay | `?` | `?` | = | SH, Linear |
| Mail | `fini.reauth_account` | Re-authenticate the account that needs it (REQ-PRV-10) | `shift-r` | `shift-r` | = | D75 |
| Mail | `fini.save_as` | Save message as .eml or PDF | `cmd-shift-s` | `ctrl-shift-s` | = | AM |
| Mail | `fini.copy_message_id` | Copy Message-ID | `cmd-alt-shift-c` | — | × | MNU |
| Mail | `fini.copy_gmail_link` | Copy link to message (Gmail web) | `cmd-alt-l` | — | × | MNU |
| Mail | `fini.open_in_gmail` | Open in Gmail | `cmd-alt-g` | — | × | MNU |
| Mail | `fini.go_to.inbox` | Go to Inbox (Critical band + Important split) | `g i` | `g i` | = | SH, VIS, D73 |
| Mail | `fini.go_to.other` | Go to Other | `g o` | `g o` | = | VIS |
| Mail | `fini.go_to.notifications` | Go to Other › Notifications | `g n` | `g n` | = | D73 |
| Mail | `fini.go_to.marketing` | Go to Other › Marketing (Promotions) | `g p` | `g p` | = | D73 |
| Mail | `fini.go_to.screener` | Go to Screener | `g y` | `g y` | = | D73 |
| Mail | `fini.go_to.starred` | Go to Starred | `g s` | `g s` | = | SH |
| Mail | `fini.go_to.drafts` | Go to Drafts | `g d` | `g d` | = | SH |
| Mail | `fini.go_to.sent` | Go to Sent | `g t` | `g t` | = | SH |
| Mail | `fini.go_to.all_mail` | Go to All Mail (where Done mail lives) | `g e` | `g e` | = | SH |
| Mail | `fini.go_to.agent_drafts` | Go to Agent Drafts queue | `g a` | `g a` | = | D73 |
| Mail | `fini.go_to.attachments` | Go to attachment library (Files) | `g f` | `g f` | = | D73 |
| Mail | `fini.go_to.muted` | Go to Muted | `g m` | `g m` | = | D73 |
| Mail | `fini.go_to.snoozed` | Go to Snoozed *(Later)* | `g z` | `g z` | = | D73 |
| Mail | `fini.go_to.outbox` | Go to Outbox (REQ-CMP-31) | `g q` | `g q` | = | D73 |
| Mail | `fini.go_to.possibly_critical` | Open Possibly critical (REQ-TRI-39) | `w` | `w` | = | D73 |
| Mail | `fini.go_to.critical` | Go to the Critical lane (the band opened out) | `g c` | `g c` | = | D139 |
| Mail | `fini.go_to.label` | Go to any label or view (picker) | `g l` | `g l` | = | New |
| List | `fini.open` | Open thread | `enter` | `enter` | = | SH |
| List | `fini.open` | Open thread | `o` | `o` | = | SH |
| List | `fini.open_in_window` | Open thread in new window | `alt-enter` | `alt-enter` | = | MNU |
| List | `fini.first` | First thread | `cmd-up` | `ctrl-home` | × | macOS; Win |
| List | `fini.last` | Last thread | `cmd-down` | `ctrl-end` | × | macOS; Win |
| List | `fini.next_split` | Next split (Important ↔ Other) | `tab` | `tab` | = | SH |
| List | `fini.previous_split` | Previous split | `shift-tab` | `shift-tab` | = | SH |
| List | `fini.select` | Select thread | `x` | `x` | = | SH |
| List | `fini.select_next` | Extend selection down | `shift-j` | `shift-j` | = | SH |
| List | `fini.select_previous` | Extend selection up | `shift-k` | `shift-k` | = | SH |
| List | `fini.select_all` | Select all in view | `cmd-a` | `ctrl-a` | = | macOS |
| List | `fini.copy_thread` | Copy subject, sender and link | `cmd-c` | `ctrl-c` | = | MNU |
| List | `fini.trash` | Move to Trash | `delete` | `delete` | = | AM |
| Screener | `fini.screener.allow` | Screen in (allow sender) | `y` | `y` | = | TRI, D71 |
| Screener | `fini.screener.block` | Screen out sender | `n` | `n` | = | TRI, D71 |
| Screener | `fini.screener.allow_notifications` | Screen in to Notifications | `p` | `p` | = | TRI, D138 |
| Screener | `fini.screener.allow_marketing` | Screen in to Marketing | `m` | `m` | = | TRI, D138 |
| AgentDrafts | `fini.agent_draft.approve` | Approve: open as a provider draft in compose | `enter` | `enter` | = | D79 |
| AgentDrafts | `fini.agent_draft.edit` | Edit the agent draft in place (stays in the queue) | `i` | `i` | = | D79 |
| AgentDrafts | `fini.agent_draft.discard` | Discard the agent draft | `delete` | `delete` | = | MNU, D79 |
| AgentDrafts | `fini.agent_draft.discard` | Discard the agent draft | `#` | `#` | = | D79 |
| AgentDrafts | `fini.agent_draft.reject` | Reject with a reason (AGT REQ-AGT-19) | `shift-delete` | `shift-delete` | = | D79 |
| AgentDraftEdit | `fini.agent_draft.finish_edit` | Keep the edit (local, still pending) and return to the queue row | `escape` | `escape` | = | CMP D8 |
| AgentDraftEdit | `fini.agent_draft.approve_first` | Send nothing; show "Approve first: Esc, then Enter" | `cmd-enter` | `ctrl-enter` | = | CMP REQ-CMP-35, D34 |
| AgentDraftEdit | `text.undo` | Undo typing | `cmd-z` | `ctrl-z` | = | macOS, D77 |
| AgentDraftEdit | `text.redo` | Redo typing | `cmd-shift-z` | `ctrl-shift-z` | = | macOS, D77 |
| AgentDraftEdit | `text.redo` | Redo typing (Windows convention) | — | `ctrl-y` | × | Win |
| AttachmentLibrary | `fini.attachment.toggle_layout` | Switch list / grid layout | `v` | `v` | = | ATT |
| AttachmentLibrary | `fini.attachment.quick_look` | Quick Look the selection | `space` | `space` | = | ATT, macOS |
| AttachmentLibrary | `fini.attachment.open` | Open with the default app | `enter` | `enter` | = | ATT |
| AttachmentLibrary | `fini.attachment.show_source` | Jump to the source message | `alt-enter` | `alt-enter` | = | ATT |
| AttachmentLibrary | `fini.attachment.save` | Save the selection | `cmd-s` | `ctrl-s` | = | ATT |
| AttachmentLibrary | `fini.attachment.copy` | Copy the selected files to the pasteboard | `cmd-c` | `ctrl-c` | = | ATT |
| AttachmentLibrary | `fini.attachment.show_duplicates` | List the messages a de-duplicated file appears in | `i` | `i` | = | ATT |
| Calendar | `fini.calendar.today` | Today | `t` | `t` | = | WIN |
| Calendar | `fini.calendar.previous_day` | Previous day | `left` | `left` | = | WIN |
| Calendar | `fini.calendar.next_day` | Next day | `right` | `right` | = | WIN |
| Calendar | `fini.calendar.open` | Open event | `enter` | `enter` | = | WIN |
| Calendar | `fini.calendar.yes` | Yes | `y` | `y` | = | WIN |
| Calendar | `fini.calendar.maybe` | Maybe | `m` | `m` | = | WIN |
| Calendar | `fini.calendar.no` | No | `n` | `n` | = | WIN |
| Reader | `fini.next_message` | Next message in thread | `n` | `n` | = | SH |
| Reader | `fini.previous_message` | Previous message in thread | `p` | `p` | = | SH |
| Reader | `fini.page_down` | Scroll down a page | `space` | `space` | = | macOS |
| Reader | `fini.page_up` | Scroll up a page | `shift-space` | `shift-space` | = | macOS |
| Reader | `fini.expand_all` | Expand all messages | `;` | `;` | = | MNU |
| Reader | `fini.collapse_all` | Collapse all messages | `:` | `:` | = | MNU |
| Reader | `fini.find` | Find in open thread | `cmd-f` | `ctrl-f` | = | macOS |
| Reader | `fini.find_next` | Find next | `cmd-g` | `ctrl-g` | = | macOS |
| Reader | `fini.find_previous` | Find previous | `cmd-shift-g` | `ctrl-shift-g` | = | macOS |
| Reader | `fini.view.load_images` | Load remote content for this message | `cmd-shift-i` | `ctrl-shift-i` | = | New |
| Reader | `fini.view.all_headers` | All headers | `cmd-shift-h` | `ctrl-shift-h` | = | AM |
| Reader | `fini.view.original_colours` | Show original / adapted colours (dark mode) | `cmd-alt-shift-d` | — | × | MNU |
| Reader | `fini.attachment.quick_look_all` | Quick Look the message's attachments | `cmd-y` | — | × | AM; Win `Ctrl+Y` is Redo |
| Reader | `fini.attachment.focus_strip` | Move focus from the body to the first attachment chip | `tab` | `tab` | = | ATT |
| Reader | `fini.print` | Print | `cmd-p` | `ctrl-p` | = | macOS |
| Reader | `fini.attachment.save_all` | Save all attachments of the message (File › Save Attachments…) | `cmd-alt-shift-s` | — | × | ATT |
| Reader | `fini.reply` | Reply in line (the same as `R`) | `enter` | `enter` | = | D166 |
| AttachmentStrip | `fini.attachment.quick_look` | Quick Look the focused chip | `space` | `space` | = | ATT, macOS |
| AttachmentStrip | `fini.attachment.open` | Open the focused chip | `enter` | `enter` | = | ATT |
| AttachmentStrip | `fini.attachment.next` | Next chip | `right` | `right` | = | ATT |
| AttachmentStrip | `fini.attachment.previous` | Previous chip | `left` | `left` | = | ATT |
| AttachmentStrip | `fini.attachment.save` | Save the focused chip | `cmd-s` | `ctrl-s` | = | ATT |
| AttachmentStrip | `fini.attachment.quick_look` | Quick Look the focused chip | `cmd-y` | — | × | ATT; Win `Ctrl+Y` is Redo |
| AttachmentStrip | `fini.attachment.copy` | Copy the file to the pasteboard | `cmd-c` | `ctrl-c` | = | ATT |
| AttachmentStrip | `fini.attachment.reveal` | Reveal the last saved copy in Finder | `cmd-alt-r` | — | × | ATT |
| AttachmentStrip | `fini.attachment.leave` | Return focus to the message body | `escape` | `escape` | = | ATT |
| AttachmentStrip | `fini.attachment.leave` | Return focus to the message body | `shift-tab` | `shift-tab` | = | ATT |
| Banner | `fini.reauth_account` | Re-authenticate this account | `r` | `r` | = | PRV, D75 |
| Banner | `fini.reauth_account` | Re-authenticate this account | `enter` | `enter` | = | D75 |
| Compose | `fini.send` | Send | `cmd-enter` | `ctrl-enter` | = | SH, MS |
| Compose | `fini.send` | Send (Apple Mail alternate) | `cmd-shift-d` | `ctrl-shift-d` | = | AM |
| Compose | `fini.send_and_done` | Send and mark Done | `cmd-shift-enter` | `ctrl-shift-enter` | = | MS |
| Compose | `fini.send_later` | Send later *(Later)* | `cmd-shift-l` | `ctrl-shift-l` | = | New |
| Compose | `fini.compose.pop_out` | Pop out inline draft | `cmd-shift-o` | `ctrl-shift-o` | = | New |
| Compose | `fini.compose.from` | Choose From address | `cmd-shift-m` | `ctrl-shift-m` | = | New |
| Compose | `fini.compose.cc` | Show and focus Cc | `cmd-shift-c` | `ctrl-shift-c` | = | SH |
| Compose | `fini.compose.bcc` | Show and focus Bcc | `cmd-shift-b` | `ctrl-shift-b` | = | SH |
| Compose | `fini.compose.attach` | Attach files | `cmd-shift-a` | `ctrl-shift-a` | = | AM |
| Compose | `fini.compose.preview` | Toggle HTML preview | `cmd-alt-p` | `ctrl-shift-p` | × | New |
| Compose | `fini.compose.plain_text` | Toggle *Plain text only* | `cmd-shift-t` | `ctrl-shift-t` | = | AM (Make Plain Text) |
| Compose | `fini.compose.save` | Save draft now | `cmd-s` | `ctrl-s` | = | macOS |
| Compose | `fini.compose.discard` | Discard draft (undoable) | `cmd-shift-delete` | `ctrl-shift-delete` | = | New |
| Compose | `fini.compose.close` | Close inline composer, keep draft | `escape` | `escape` | = | SH |
| ComposeText | `fini.compose.close` | Close inline composer, keep draft | `escape` | `escape` | = | SH |
| ComposeText | `fini.compose.bold` | Bold (Markdown wrap) | `cmd-b` | `ctrl-b` | = | macOS |
| ComposeText | `fini.compose.italic` | Italic (Markdown wrap) | `cmd-i` | `ctrl-i` | = | macOS |
| ComposeText | `fini.compose.link` | Insert link (Markdown wrap) | `cmd-shift-k` | `ctrl-shift-k` | = | New |
| ComposeText | `text.undo` | Undo typing | `cmd-z` | `ctrl-z` | = | macOS, D77 |
| ComposeText | `text.redo` | Redo typing | `cmd-shift-z` | `ctrl-shift-z` | = | macOS, D77 |
| ComposeText | `text.redo` | Redo typing (Windows convention) | — | `ctrl-y` | × | Win |
| ComposeText | `text.find` | Find in draft | `cmd-f` | `ctrl-f` | = | macOS |
| ComposeText | `text.paste_plain` | Paste and match style | `cmd-alt-shift-v` | `ctrl-shift-v` | × | macOS; Win |
| ComposeText | `spelling.next` | Check document now (next misspelling) | `cmd-;` | `f7` | × | macOS; Office |
| ComposeText | `spelling.panel` | Show spelling and grammar | `cmd-shift-;` | — | × | macOS (⌘:) |
| Autocomplete | `autocomplete.next` | Next suggestion | `down` | `down` | = | macOS |
| Autocomplete | `autocomplete.previous` | Previous suggestion | `up` | `up` | = | macOS |
| Autocomplete | `autocomplete.accept` | Accept suggestion | `enter` | `enter` | = | macOS |
| Autocomplete | `autocomplete.accept` | Accept suggestion | `tab` | `tab` | = | macOS |
| Autocomplete | `autocomplete.dismiss` | Close the suggestion list | `escape` | `escape` | = | macOS |
| QuoteBlock | `fini.quote.toggle` | Expand / collapse the quote | `space` | `space` | = | CMP |
| QuoteBlock | `fini.quote.remove` | Remove the quote (undo with `Cmd-Z`) | `delete` | `delete` | = | CMP |
| QuoteBlock | `fini.quote.leave` | Return focus to the body | `up` | `up` | = | CMP |
| QuoteBlock | `fini.quote.leave` | Return focus to the body | `escape` | `escape` | = | CMP |
| SearchText | `fini.search.close` | Leave search, restore previous view and selection | `escape` | `escape` | = | SH, SRC |
| SearchText | `fini.search.run` | Run search | `enter` | `enter` | = | SRC |
| SearchText | `fini.search.recent_next` | Next recent search or suggestion | `down` | `down` | = | SRC |
| SearchText | `fini.search.recent_previous` | Previous recent search or suggestion | `up` | `up` | = | SRC |
| SearchText | `text.undo` | Undo typing | `cmd-z` | `ctrl-z` | = | macOS, D77 |
| SearchText | `text.redo` | Redo typing | `cmd-shift-z` | `ctrl-shift-z` | = | macOS, D77 |
| SearchText | `text.redo` | Redo typing (Windows convention) | — | `ctrl-y` | × | Win |
| FindText | `fini.find_next` | Next match | `enter` | `enter` | = | macOS |
| FindText | `fini.find_previous` | Previous match | `shift-enter` | `shift-enter` | = | macOS |
| FindText | `fini.back` | Close the Find bar | `escape` | `escape` | = | macOS |
| FindText | `fini.find` | Select what is typed | `cmd-f` | `ctrl-f` | = | macOS |
| FindText | `fini.find_next` | Next match | `cmd-g` | `ctrl-g` | = | macOS |
| FindText | `fini.find_previous` | Previous match | `cmd-shift-g` | `ctrl-shift-g` | = | macOS |
| FindText | `text.undo` | Undo typing | `cmd-z` | `ctrl-z` | = | macOS, D77 |
| FindText | `text.redo` | Redo typing | `cmd-shift-z` | `ctrl-shift-z` | = | macOS, D77 |
| FindText | `text.redo` | Redo typing (Windows convention) | — | `ctrl-y` | × | Win |
| TextInput | `text.undo` | Undo typing | `cmd-z` | `ctrl-z` | = | macOS, D77 |
| TextInput | `text.redo` | Redo typing | `cmd-shift-z` | `ctrl-shift-z` | = | macOS, D77 |
| TextInput | `text.redo` | Redo typing (Windows convention) | — | `ctrl-y` | × | Win |
| Palette | `palette.next` | Next result | `down` | `down` | = | Linear |
| Palette | `palette.previous` | Previous result | `up` | `up` | = | Linear |
| Palette | `palette.run` | Run the selected command | `enter` | `enter` | = | Linear |
| Palette | `palette.go_to` | Go to the selected label or account | `tab` | `tab` | = | New |
| Palette | `palette.close` | Close the palette | `escape` | `escape` | = | Linear |
| Palette | `text.undo` | Undo typing in the query | `cmd-z` | `ctrl-z` | = | macOS, D77 |
| Palette | `text.redo` | Redo typing in the query | `cmd-shift-z` | `ctrl-shift-z` | = | macOS, D77 |
| Palette | `text.redo` | Redo typing (Windows convention) | — | `ctrl-y` | × | Win |
| Overlay | `overlay.close` | Close the overlay | `escape` | `escape` | = | Linear |
| Overlay | `overlay.close` | Close the overlay | `?` | `?` | = | Linear |
<!-- keymap:end -->

Notes on the table:

- **Undo is one stack** (REQ-TRI-25). `U` and `Cmd-Z` outside text fields reverse the most recent action of any kind: a triage action, a send still in its undo-send hold (REQ-CMP-29), or a discarded draft. Inside a text field `Cmd-Z` always undoes typing, including during an undo-send hold; the send is then undone with `U` once focus leaves the field, with the toast's Undo button, or with *Undo Send* in the palette (D77).
- **Screener** inherits everything from `List` and `Mail`: `J`/`K` move, `Enter` opens, `E` marks the thread Done without deciding the sender, `G` chords leave. It adds only `Y` and `N`.
- **Agent Drafts** inherits navigation from `List`. Triage keys such as `E`, `S` or `R` fall back to `Mail` but do nothing there, because their enabled-when needs a thread and an agent draft row is not one. `Cmd-Enter` is bound nowhere in `AgentDrafts` or its parents, so it does nothing in the queue (REQ-CMP-35).
- **Agent-draft editor.** `I` in the queue edits the draft in place in the `AgentDraftEdit` text context. Its parent is `Global`, not `AgentDrafts` and not `Compose`: queue keys cannot fire while typing, and `Compose`'s `fini.send` is not reachable. `Cmd-Enter` (Windows `Ctrl+Enter`) is bound to `fini.agent_draft.approve_first`, which sends nothing and shows "Approve first: Esc, then Enter". `Esc` keeps the edit locally and returns focus to the draft's row. **Approve (`Enter` in the queue) is the only way forward**: it writes the provider draft and opens it in compose, where the normal Send keys apply (REQ-KEY-33, decisions.md D34).
- **Re-authentication.** `Shift-R` in the list or reader re-authenticates the account whose banner is showing (the focused thread's account if several need it, otherwise the first in sidebar order). With the banner itself focused (`Ctrl-Tab` reaches it, or a click), `R` or `Enter` does the same (REQ-PRV-10, D75).
- **Composer field order.** `Tab` and `Shift-Tab` in a composer move focus From → To → Cc → Bcc → Subject → body and wrap round, skipping a hidden Cc or Bcc. In a recipient field `Tab`, `,` and `Enter` first commit the typed address as a token. This is editor behaviour, not a keymap entry, so it is not in the table (D163).
- **Quote block focus.** `↓` on the last line of the compose body moves focus to the quote block. This is editor behaviour, not a keymap entry, so it is not in the table.
- **Not default bindings:** the optional system-wide *New Message* hotkey (Settings → Keyboard, default none) and any key a user assigns to a saved search (SRC). Both are user entries in `keymap.json` and are checked for conflicts when recorded.

### Deliberate overrides

An inner context may rebind a key its parent also binds only if the pair is listed here. The check script fails on any undeclared shadow.

<!-- shadows:begin -->
| Context | Key | Platform | Inner command | Replaces (from parent) | Why |
|---|---|---|---|---|---|
| AgentDrafts | `enter` | both | `fini.agent_draft.approve` | `fini.open` | An agent draft is not a thread; opening it is Approve |
| AgentDrafts | `delete` | both | `fini.agent_draft.discard` | `fini.trash` | Same gesture as trashing a thread |
| AgentDrafts | `#` | both | `fini.agent_draft.discard` | `fini.trash` | Same gesture as trashing a thread |
| AttachmentLibrary | `v` | both | `fini.attachment.toggle_layout` | `fini.move` | ATT's library key; attachments cannot be moved |
| AttachmentLibrary | `enter` | both | `fini.attachment.open` | `fini.open` | A row is an attachment, not a thread |
| AttachmentLibrary | `alt-enter` | both | `fini.attachment.show_source` | `fini.open_in_window` | ATT: ⌥ Enter jumps to the source message |
| AttachmentStrip | `space` | both | `fini.attachment.quick_look` | `fini.page_down` | Finder's Quick Look gesture on a focused file |
| AttachmentStrip | `escape` | both | `fini.attachment.leave` | `fini.back` | Leave the strip before leaving the thread |
| AttachmentStrip | `enter` | both | `fini.attachment.open` | `fini.reply` | A focused chip opens its file; `Enter` replies only from the message body (D166) |
| ComposeText | `cmd-z` | macOS | `text.undo` | `fini.undo` | Text undo in text fields (D77) |
| ComposeText | `cmd-shift-z` | macOS | `text.redo` | `fini.redo` | Text redo in text fields (D77) |
| ComposeText | `ctrl-z` | Windows | `text.undo` | `fini.undo` | As above |
| ComposeText | `ctrl-shift-z` | Windows | `text.redo` | `fini.redo` | As above |
| ComposeText | `ctrl-y` | Windows | `text.redo` | `fini.redo` | As above |
| AgentDraftEdit | `cmd-z` | macOS | `text.undo` | `fini.undo` | Text undo in the agent-draft editor (D77) |
| AgentDraftEdit | `cmd-shift-z` | macOS | `text.redo` | `fini.redo` | Text redo in the agent-draft editor (D77) |
| AgentDraftEdit | `ctrl-z` | Windows | `text.undo` | `fini.undo` | As above |
| AgentDraftEdit | `ctrl-shift-z` | Windows | `text.redo` | `fini.redo` | As above |
| AgentDraftEdit | `ctrl-y` | Windows | `text.redo` | `fini.redo` | As above |
| SearchText | `cmd-z` | macOS | `text.undo` | `fini.undo` | D77 |
| SearchText | `cmd-shift-z` | macOS | `text.redo` | `fini.redo` | D77 |
| SearchText | `ctrl-z` | Windows | `text.undo` | `fini.undo` | D77 |
| SearchText | `ctrl-shift-z` | Windows | `text.redo` | `fini.redo` | D77 |
| SearchText | `ctrl-y` | Windows | `text.redo` | `fini.redo` | D77 |
| FindText | `cmd-z` | macOS | `text.undo` | `fini.undo` | D77 |
| FindText | `cmd-shift-z` | macOS | `text.redo` | `fini.redo` | D77 |
| FindText | `ctrl-z` | Windows | `text.undo` | `fini.undo` | D77 |
| FindText | `ctrl-shift-z` | Windows | `text.redo` | `fini.redo` | D77 |
| FindText | `ctrl-y` | Windows | `text.redo` | `fini.redo` | D77 |
| TextInput | `cmd-z` | macOS | `text.undo` | `fini.undo` | D77 |
| TextInput | `cmd-shift-z` | macOS | `text.redo` | `fini.redo` | D77 |
| TextInput | `ctrl-z` | Windows | `text.undo` | `fini.undo` | D77 |
| TextInput | `ctrl-shift-z` | Windows | `text.redo` | `fini.redo` | D77 |
| TextInput | `ctrl-y` | Windows | `text.redo` | `fini.redo` | D77 |
| Palette | `cmd-z` | macOS | `text.undo` | `fini.undo` | D77 |
| Palette | `cmd-shift-z` | macOS | `text.redo` | `fini.redo` | D77 |
| Palette | `ctrl-z` | Windows | `text.undo` | `fini.undo` | D77 |
| Palette | `ctrl-shift-z` | Windows | `text.redo` | `fini.redo` | D77 |
| Palette | `ctrl-y` | Windows | `text.redo` | `fini.redo` | D77 |
| QuoteBlock | `escape` | both | `fini.quote.leave` | `fini.compose.close` | First `Esc` leaves the quote, the second closes the composer |
| Autocomplete | `escape` | both | `autocomplete.dismiss` | `fini.compose.close` | First `Esc` closes suggestions, the second closes the composer |
| AgentDrafts | `i` | both | `fini.agent_draft.edit` | `fini.view.metadata` | `superhuman` preset only, where `I` is Metadata |
| AttachmentLibrary | `i` | both | `fini.attachment.show_duplicates` | `fini.view.metadata` | `superhuman` preset only |
| AttachmentLibrary | `cmd-c` | macOS | `fini.attachment.copy` | `fini.copy_thread` | A row is a file; copy the file |
| AttachmentLibrary | `ctrl-c` | Windows | `fini.attachment.copy` | `fini.copy_thread` | As above |
| AttachmentStrip | `cmd-y` | macOS | `fini.attachment.quick_look` | `fini.attachment.quick_look_all` | ATT: ⌘Y on a chip previews that chip |
<!-- shadows:end -->

## Command registry: unbound commands

Under D29 every command id lives in this file. The commands below have **no default key**: they are reached from the menus, the palette (REQ-KEY-01) or Settings only, so the Key column is blank. A user can still bind any of them in `keymap.json` (REQ-KEY-15). `scripts/keymap-check.py --crossref` reads this block. It fails if any row has a key, if a row also appears in the binding table, if a row's *Appears in* files differ from where the id is actually used, or if a row's id is used by no other spec file.

<!-- registry:begin -->
| Command | Title | Appears in | Key |
|---|---|---|---|
| `fini.about` | About Fini | 11 › App menu | |
| `fini.account.add` | Add Account… | 11 › File | |
| `fini.account.remove` | Account ▸ Revoke Access and Remove… | 11 › Mailbox | |
| `fini.account.resync` | Account ▸ Full Resync… | 11 › Mailbox | |
| `fini.account.toggle_sync` | Account ▸ Pause Sync / Resume Sync | 11 › Mailbox | |
| `fini.check_updates` | Check for Updates… | 11 › App menu | |
| `fini.compose.quote_decrease` | Quote Level ▸ Decrease | 11 › Format | |
| `fini.compose.quote_increase` | Quote Level ▸ Increase | 11 › Format | |
| `fini.compose.spellcheck_toggle` | Spelling ▸ Check Spelling While Typing | 11 › Edit | |
| `fini.copy_sender` | Copy Sender Address | 11 › Message row (list) | |
| `fini.done_all_in_view` | Mark All in View Done… | 11 › Mailbox | |
| `fini.empty_spam` | Empty Spam | 11 › Mailbox | |
| `fini.empty_trash` | Empty Trash | 11 › Mailbox | |
| `fini.export_diagnostics` | Export Diagnostics… | 11 › Help | |
| `fini.forward_as_attachment` | Forward as Attachment | 11 › Message | |
| `fini.go_to.screened_out` | Screened Out | 10; 11 › Go | |
| `fini.help` | Fini Help | 11 › Help | |
| `fini.help.mcp` | Connect an Agent (MCP Guide) | 11 › Help | |
| `fini.help.whats_new` | What's New in Fini | 11 › Help | |
| `fini.help.phone` | Use Fini with Your Phone | 11 › Help | |
| `fini.make_default_mail_app` | Make Fini the Default Mail App | 11 › App menu | |
| `fini.mark_all_read` | Mark All as Read in View | 11 › Mailbox | |
| `fini.redirect` | Redirect… | 11 › Message | |
| `fini.report_issue` | Report an Issue… | 11 › Help | |
| `fini.rule_from_message` | Create Rule from Message… | 11 › Message | |
| `fini.rules` | Rules… | 11 › Mailbox | |
| `fini.screener.unblock` | Unblock Sender | 11 › Message row (list); palette (D171) | |
| `fini.search.edit_saved` | Edit Saved Searches… | 11 › Mailbox | |
| `fini.search.save` | New Saved Search… | 11 › Mailbox | |
| `fini.settings.accounts` | Accounts… | 11 › App menu | |
| `fini.sync_account` | Sync Account | 11 › Mailbox | |
| `fini.sync_status` | Sync Status… | 11 › Mailbox | |
| `fini.toggle_offline` | Go Offline / Go Online | 11 › Mailbox | |
| `fini.unsubscribe` | Unsubscribe… | 11 › Message | |
| `fini.view.density` | Density ▸ Compact / Comfortable / Roomy | 11 › View | |
| `fini.view.reader_position` | Reader ▸ Right / Below / Off | 11 › View | |
| `fini.view.theme` | Appearance ▸ System / Light / Dark | 11 › View | |
| `fini.window.viewer` | Message Viewer | 11 › Window | |
<!-- registry:end -->

## Command coverage by source file

Every key named in another spec file, and where it lands in the table. Rows marked **changes** are listed again under *Changes other files must make*.

| File | Keys or commands named there | Resolution in this file |
|---|---|---|
| 02 PRV | `fini.reauth_account` on `R` only while the banner has focus, reached with `Tab` (REQ-PRV-10); `G 1`–`G 9` account jumps (REQ-PRV-27) | `Banner` `R`/`Enter` as asked, plus `Shift-R` from `Mail`; the banner is reached with `Ctrl-Tab`, because `Tab` in the list switches splits; accounts are `Cmd-1`…`Cmd-9` (**changes**) |
| 03 TRI | Names commands only (D29) and hands 09 five constraints: Reclassify not on `C`; Mark read/unread not on Undo's key; a Go to key for every view (Important, Other cycling Notifications › Marketing, Screener, Starred, Snoozed, Muted, All Mail); single keys for Next/Previous; a single key for Open Possibly critical (REQ-TRI-39) | Reclassify `Shift-C` then `1`–`4`; read/unread `Shift-U` (Undo is `U`); `G I`, `G O` (pressing `G O` again cycles Notifications, Marketing), `G N`, `G P`, `G Y`, `G S`, `G Z`, `G M`, `G E`; `J`/`K`; Possibly critical `W`. One wording change (**changes**) |
| 04 RDR | `J`, `K`, `E`, `H`, `Cmd-K`, `Cmd-C` in the body | `Mail`, `Global`; `Cmd-C` in the body is system copy |
| 05 CMP | `C`, `R`, `A`, `F`, `Cmd-Shift-O`, `Cmd-Enter`, `Cmd-Shift-Enter`, `Cmd-Shift-L`, `Cmd-Opt-P`, `Cmd-B`/`I`, `Cmd-Shift-K`, `Cmd-Shift-A`/`C`/`B`/`M`, `Esc`, quote `Space`/`Delete`, `U`/`Cmd-Z` undo send, Discard, Agent Drafts actions, `G A` | All bound (`Compose`, `ComposeText`, `QuoteBlock`, `AgentDrafts`) |
| 06 ATT | `AttachmentStrip`: `Tab`/`Shift-Tab`, `←`/`→`, `Space`, `⌘Y`, `Enter`, `⌘S`, `⌥⇧⌘S`, `⌘C`, `⌥⌘R`, `Esc`; library `G F`, `V`, `I`, `⌥Enter` (REQ-ATT-27 to REQ-ATT-31, D66) | All carried: `Reader` `Tab` and `⌥⇧⌘S`, `AttachmentStrip`, `AttachmentLibrary`; `Space` and `⌘Y` act on the chip only while the strip has focus. 06 then names commands only (**changes**) |
| 07 SRC | `/`, `Esc`, `⌘F`, arrows and `Enter` in recent searches, keys for saved searches | `Mail`, `SearchText`, `Reader`; saved-search keys are user entries |
| 08 AGT | Review outcomes approved, edited, discarded, rejected (D81); `agents.toggle_pause` (REQ-AGT-35) | `AgentDrafts` `Enter`/`I`/`Delete`/`Shift-Delete`; `agents.toggle_pause` on `Cmd-Shift-.` |
| 10 WIN | footer hints, `G O`, `⇧⌘N`, `Esc`, `Tab`/`⇧Tab` cycling panes (REQ-WIN-21) | Pane cycling is `Ctrl-Tab` / `Ctrl-Shift-Tab`; `Tab` in List switches split (**changes**) |
| 11 MNU | every ⌘ shortcut and single key in the menu tables | All reconciled; 16 menu edits (**changes**) |
| 12 SET | presets Fini / Gmail / Apple Mail, sequence timeout 1000 ms, single-key toggle, global New Message hotkey | Presets are `fini` and `superhuman`; timeout 1500 ms (**changes**) |
| 14 PLT | menu bar extra "Pause agents"; `E`, `S`, `J`/`K`, `U` latency | `agents.toggle_pause`; `Mail` |
| 15 SEC | "Pause all agents" shortcut (REQ-SEC-24); `R` on a DMARC-fail message opens a confirmation (REQ-SEC-15) | `agents.toggle_pause` on `Cmd-Shift-.` / `Ctrl+Shift+.`; REQ-SEC-15 is behaviour of `fini.reply`, not a different binding |

**Commands with no default key** (reachable from `Cmd-K` and their menu): About, Check for Updates, Accounts…, Make Fini the Default Mail App, Show All, Export as PDF, Add Account, Save Attachments… (reader level), Reader position, Density, Appearance, Forward as Attachment, Unsubscribe, Create Rule from Message, Sync Account, Go Offline / Online, Mark All as Read in View, Done All in View, New Saved Search, Edit Saved Searches, Rules, Empty Trash, Empty Spam, Full Resync, Pause / Resume Sync, Revoke Access and Remove, Sync Status, Zoom (window), Bring All to Front, Fini Help, Connect an Agent, What's New, Report an Issue, Export Diagnostics, Refresh Signatures, Remove Signature, Convert Signature to Text, Revert Agent Labels, Undo Send, Classify Thread…

## Chords

`G` and `Shift-C` start chords in `Mail` and every context below it. The second key must come within 1,500 ms. After 300 ms without a second key, the footer shows the prefix and the valid continuations (`G … I Inbox · O Other · N Notifications · …`). `Esc`, the timeout, or a key with no continuation cancels the chord, and the cancelling key is discarded, not passed on. No context binds `G` or `Shift-C` alone.

| Prefix | Continuations |
|---|---|
| `G` | `I` Inbox, `O` Other, `N` Notifications, `P` Marketing, `Y` Screener, `S` Starred, `D` Drafts, `T` Sent, `E` Done, `A` Agent Drafts, `F` Files (attachments), `M` Muted, `Z` Snoozed *(Later)*, `Q` Outbox, `L` label picker |
| `Shift-C` | `1` Critical, `2` Important, `3` Notification, `4` Marketing, `S` apply this thread's class to the sender |

*Inbox* and *Important* are one destination: 03 defines Inbox as the Critical band followed by the Important split, so `G I` opens it, and `Tab` moves to the Other split.

## Conflict check: macOS

Each standard macOS shortcut from Apple's *Mac keyboard shortcuts* page and the Cocoa text system, and what Fini does with it. The script reads the two lists below.

<!-- reserved-mac:begin -->
| Keystroke | System meaning | Fini |
|---|---|---|
| `cmd-space` | Spotlight | Never bound |
| `ctrl-space` | Previous input source | Never bound |
| `ctrl-cmd-space` | Emoji & Symbols | Never bound |
| `cmd-alt-space` | Spotlight in Finder | Never bound |
| `cmd-tab` | Switch app | Never bound |
| ``cmd-` `` | Switch window | Never bound |
| `cmd-shift-3` | Screenshot | Never bound |
| `cmd-shift-4` | Screenshot selection | Never bound |
| `cmd-shift-5` | Screenshot tool | Never bound |
| `cmd-shift-6` | Touch Bar screenshot | Never bound |
| `ctrl-cmd-q` | Lock screen | Never bound |
| `cmd-shift-q` | Log out | Never bound |
| `cmd-alt-escape` | Force Quit | Never bound |
| `cmd-alt-d` | Show / hide Dock | Never bound (11's ⌥⌘D is removed) |
| `ctrl-up` | Mission Control | Never bound |
| `ctrl-down` | App windows | Never bound |
| `ctrl-left` | Space left | Never bound |
| `ctrl-right` | Space right | Never bound |
| `ctrl-[1-9]` | Switch to Desktop N (when enabled) | Never bound (11's ⌃1–⌃9 are removed) |
| `ctrl-f[1-8]` | Full Keyboard Access focus keys | Never bound |
| `cmd-t` | Show Fonts | Never bound |
| `cmd-shift-/` | Help menu search | Kept, not bound by Fini |
| `ctrl-a` | Line start (Cocoa text) | Never bound |
| `ctrl-e` | Line end | Never bound |
| `ctrl-f` | Forward char | Never bound |
| `ctrl-b` | Back char | Never bound |
| `ctrl-n` | Next line | Never bound |
| `ctrl-p` | Previous line | Never bound |
| `ctrl-k` | Kill line | Never bound |
| `ctrl-d` | Delete forward | Never bound |
| `ctrl-h` | Delete back | Never bound |
| `ctrl-t` | Transpose | Never bound |
| `ctrl-o` | Open line | Never bound |
| `ctrl-y` | Yank | Never bound |
<!-- reserved-mac:end -->

**Kept shortcuts** keep their standard meaning in every context. The script resolves each one in every context (with fallback) and fails if it reaches any command outside the allowed set. *(unbound)* means Fini never binds it and the system or Cocoa handles it.

<!-- kept-mac:begin -->
| Keystroke | Standard meaning | Allowed Fini commands |
|---|---|---|
| `cmd-h` | Hide app | `app.hide` |
| `cmd-alt-h` | Hide others | `app.hide_others` |
| `cmd-m` | Minimise | `window.minimize` |
| `cmd-q` | Quit | `app.quit` |
| `cmd-w` | Close window | `window.close` |
| `cmd-,` | Settings | `fini.settings` |
| `cmd-c` | Copy | `fini.copy_thread`, `fini.attachment.copy` |
| `cmd-v` | Paste | (unbound) |
| `cmd-x` | Cut | (unbound) |
| `cmd-a` | Select all | `fini.select_all` |
| `cmd-z` | Undo | `fini.undo`, `text.undo` |
| `cmd-shift-z` | Redo | `fini.redo`, `text.redo` |
| `cmd-f` | Find | `fini.find`, `text.find` |
| `cmd-g` | Find next | `fini.find_next` |
| `cmd-shift-g` | Find previous | `fini.find_previous` |
| `cmd-e` | Use selection for find | (unbound) |
| `cmd-j` | Jump to selection | (unbound) |
| `cmd-b` | Bold | `fini.compose.bold` |
| `cmd-i` | Italic | `fini.compose.italic` |
| `cmd-p` | Print | `fini.print` |
| `cmd-shift-p` | Page Setup (File menu, system item; why HTML preview is `Cmd-Opt-P`) | (unbound) |
| `cmd-s` | Save | `fini.compose.save`, `fini.attachment.save` |
| `cmd-n` | New | `fini.compose` |
| `ctrl-cmd-f` | Full screen | `window.full_screen` |
| `cmd-shift-c` | Show Colors (rich text) | **Override:** `fini.compose.cc` in Compose only (no rich-text editor, so Colors has no use) |
| `cmd-0` | Actual size (browsers) | **Override:** `fini.account.all` (D23); Actual size is `cmd-alt-0` |
<!-- kept-mac:end -->

## Conflict check: Windows

<!-- reserved-win:begin -->
| Keystroke or rule | System meaning | Fini |
|---|---|---|
| `ctrl-alt-*` | AltGr on European layouts (types `@`, `€`) | No default uses `Ctrl+Alt` |
| `win-*` | Windows shell | Never bound |
| `alt-[a-z]` | Menu access keys (`Alt+F` File …) | Never bound |
| `f10` | Menu bar | Never bound |
| `ctrl-shift-[0-9]` | Keyboard layout hotkeys (with several input languages) | Never bound; this is why Actual size is not `Ctrl+Shift+0` |
| `ctrl-alt-delete` | Secure attention | Never bound |
| `ctrl-shift-escape` | Task Manager | Never bound |
| `alt-tab` | Switch app | Never bound |
| `alt-f4` | Close window | Left to the system |
| `alt-space` | Window menu | Never bound |
| `ctrl-escape` | Start menu | Never bound |
<!-- reserved-win:end -->

<!-- kept-win:begin -->
| Keystroke | Standard meaning | Allowed Fini commands |
|---|---|---|
| `ctrl-c` | Copy | `fini.copy_thread`, `fini.attachment.copy` |
| `ctrl-v` | Paste | (unbound) |
| `ctrl-x` | Cut | (unbound) |
| `ctrl-a` | Select all | `fini.select_all` |
| `ctrl-z` | Undo | `fini.undo`, `text.undo` |
| `ctrl-y` | Redo | `fini.redo`, `text.redo` |
| `ctrl-shift-z` | Redo | `fini.redo`, `text.redo` |
| `ctrl-s` | Save | `fini.compose.save`, `fini.attachment.save` |
| `ctrl-p` | Print | `fini.print` |
| `ctrl-f` | Find | `fini.find`, `text.find` |
| `ctrl-n` | New | `fini.compose` |
| `ctrl-w` | Close window | `window.close` |
| `ctrl-0` | Reset zoom (browsers) | **Override:** `fini.account.all` (D23) |
<!-- kept-win:end -->

## Windows mapping

The rule: `Cmd` → `Ctrl`, `Opt` → `Alt`, `Shift` → `Shift`. Keys with no modifier, and chords, are unchanged. Every row marked `×` in the binding table is an exception, for one of four reasons:

1. **The mechanical form would use `Ctrl+Alt`** (AltGr): Focus search → `Ctrl+E` (Outlook), Raw source → `Ctrl+U` (view-source), HTML preview → `Ctrl+Shift+P`, Paste and match style → `Ctrl+Shift+V`, Next/previous account → `Ctrl+PageDown`/`PageUp`, New viewer window → `Ctrl+Shift+N`. Where no good free key exists (Save all attachments `⌥⇧⌘S`, Reveal `⌥⌘R`, Star menu form, Metadata menu form, Copy Message-ID, Copy Gmail link, Open in Gmail, Original colours, Shortcut bar, Agent Activity, Sync Activity, Close All, Minimise All, Quit and Keep Windows, Spelling panel) the Windows binding is none; the single key, the `≡` menu and `Ctrl+K` still reach the command.
2. **The mechanical form would use `Ctrl+Win`** or a reserved key: Sidebar `⌃⌘S` → `Ctrl+Shift+E`; Full screen `⌃⌘F` → `F11`; Actual size `⌥⌘0` → `Ctrl+Shift+Backspace` (not `Ctrl+Shift+0`, a layout hotkey, D78).
3. **Windows has its own convention:** Sync all → `F9` (Outlook Send/Receive), pane focus → `F6`/`Shift+F6`, Back/Forward → `Alt+←`/`Alt+→`, First/last thread → `Ctrl+Home`/`Ctrl+End`, Check spelling → `F7` (Office), Redo also on `Ctrl+Y`, Quick Look (`⌘Y`, in the reader and on a chip) → none because `Ctrl+Y` is Redo.
4. **No Windows equivalent:** Hide, Hide Others, Minimise (system `Win+↓`).

## Command palette (`Cmd-K`)

- **Opens everywhere,** including inside compose fields, because `Cmd-K` has no system meaning. It captures the current selection (the threads it will act on) when it opens and shows "Acting on 3 threads" in its header.
- **Searches:** every command (by title and aliases), go-to destinations, labels, accounts and saved searches. The last row is always *Search mail for "…"*, which runs the query as a mail search.
- **Empty query:** the five most recently used commands, then the most useful ones for the current context (on an open thread: Reply, Done, Star, Metadata).
- **Ranking:** each candidate gets the best match tier, then boosts:

  | Tier | Score | Example (`query` → match) |
  |---|---|---|
  | Exact title or alias | 1000 | `done` → Done |
  | Title prefix | 800 | `rep` → Reply |
  | Word-initial acronym | 600 | `sad` → **S**end **a**nd **D**one |
  | Prefix of a later word | 500 | `all` → Reply All |
  | Substring | 300 | `ply` → Reply |
  | Fuzzy subsequence | 100 − 5 × gaps | `rpl` → Reply |

  Boosts: frecency up to +200 (each use adds weight that halves every 7 days), and +100 for commands that apply to the captured selection. Ties are broken alphabetically by title, so the order is deterministic.
- **Aliases carry other clients' vocabulary:** `archive` → Done, `remind` / `later` → Snooze, `trash` / `delete` → Trash, `headers` / `source` → Metadata / Raw source, `inbox` / `important` → Inbox, `files` → Attachment library, `reclassify` / `class` → Classify.
- **Unavailable commands** are hidden unless the query matches their title or alias exactly. Then they are shown dimmed with the reason ("Needs a selected thread").
- **Every row shows its shortcut** on the active platform, so the palette teaches the keys (Superhuman and Linear do the same).
- **Look (D143):** a 600 pt sheet near the top of the window over a dimmed window. The query sits in its own row after the command glyph, with "Acting on N threads" quiet at its right. Each row has an icon, the title, the command's group (its category, or Label, Account, Saved search) and its shortcut keycap. The selected row is filled so that it stands out from the sheet in light and dark alike, as in the frame. A hint row closes it: ↑↓ navigate, ⏎ run, Esc close.

## Shortcut overlay (`?`)

A sheet over the main window lists every binding in the active keymap, user overrides included, grouped by category (Navigation, Triage, Classify, Compose, View, Search, Go to, Accounts, Attachments, Agents). The section for the focused context comes first. Chords are written "G I" in one keycap, and a command with several bindings shows them in one row ("J / ↓"; ⌘1 to ⌘9 as "⌘1–9"). Typing filters the list by action or key; `Esc` or `?` closes it. The sheet follows the design frame keyboard-shortcuts-overlay (D143): 1100 pt wide, titled "Keyboard shortcuts" with "? or Esc to close · edit in Settings › Keyboard" at its right, the sections flowed in order into four columns, each row its title with the keycap at the right.

## User keymap

- **File:** `~/Library/Application Support/Fini/keymap.json` (macOS) and `%APPDATA%\Fini\keymap.json` (Windows). It is a JSON array of `{ "context": "<Context>" | null, "bindings": { "<keystroke>": "<command>" | null } }`, the same shape as Zed's and Allele's keymaps. `null` as the value unbinds a default. `//` line comments are allowed.
- **Merging:** user entries override the preset per `(context, keystroke)`. Every other default stays.
- **Presets** (`keyboard.preset` in settings): `fini` (default, the table above) and `superhuman`. Like Mimestream's shortcut sets, a preset changes a fixed list of `Mail` bindings:

<!-- presets:begin -->
| Context | Key | `fini` | `superhuman` |
|---|---|---|---|
| Mail | `z` | `fini.snooze` | `fini.undo` |
| Mail | `u` | `fini.undo` | `fini.toggle_read` |
| Mail | `h` | `fini.view.metadata` | `fini.snooze` |
| Mail | `i` | (unbound) | `fini.view.metadata` |
| Mail | `shift-u` | `fini.toggle_read` | (unbound) |
<!-- presets:end -->

  Mute is `Shift-M` in both presets (D70), so it is no longer a preset difference.
- **Live reload:** saving the file applies it within one second, without a restart.
- **Errors:** an unparseable file leaves the previous keymap in force. An unknown command or context skips that entry. Both show a banner naming the line, and the rest of the file applies.
- **Settings → Keyboard** (SET) edits the same file. It shows every command with its bindings, records a new keystroke, and warns about a conflict in the same context, an undeclared shadow of a parent binding, a chord-prefix clash, or a reserved shortcut on either platform before saving.

## Verification script

`scripts/keymap-check.py` parses the marked blocks in this file (contexts, binding table, deliberate overrides, presets, reserved and kept lists) and checks, for both presets and both platforms:

1. no `(context, keystroke)` pair bound twice to different commands;
2. no inner binding shadows a parent binding unless the pair is in *Deliberate overrides*;
3. no single-key binding equals a chord prefix reachable in the same context;
4. no unmodified character binding is reachable from a text context;
5. no binding hits a reserved shortcut (macOS list; Windows list including `Ctrl+Alt`, `Win`, `Alt+letter`, `F10`, `Ctrl+Shift+digit`);
6. every Kept shortcut resolves, in every context, only to its allowed commands or to nothing;
7. every `=` row's Windows key is the mechanical translation of its macOS key, and every `×` row differs from it;
8. the two presets differ in exactly the keys of the preset table;
9. `Send`, `Send and Done` and `Send later` carry `cmd` (macOS) or `ctrl` (Windows);
10. no Send command is reachable, even through fallback, from `AgentDrafts` or `AgentDraftEdit` (`agent_draft_send_reachable=0`). Parenting the editor on `Compose` makes it fail (12 reachable Send keys in the current table).

Output of `python3 scripts/keymap-check.py docs/spec/09-keyboard-commands.md` on this revision:

<!-- check-summary:begin -->
```
contexts=18 table_rows=211
bindings mac/fini=213
bindings mac/superhuman=213
bindings win/fini=199
bindings win/superhuman=199
reserved_mac=49 reserved_win_rules=11 kept_mac=26 kept_win=13 declared_overrides=54
win_exceptions=44 win_mechanical_mismatch=0
preset_diff=5 keys h i shift-u u z (expected h i shift-u u z)
send_without_modifier=0
agent_draft_send_reachable=0
KEYMAP-CHECK collisions=0 undeclared_shadows=0 chord_conflicts=0 text_leaks=0 reserved_hits=0 kept_violations=0 RESULT=PASS
```
<!-- check-summary:end -->

**Cross-file check (REQ-KEY-32).** `python3 scripts/keymap-check.py docs/spec/09-keyboard-commands.md --crossref` checks the other spec files against this one:

- **A. Command ids.** Every backticked `fini.*` command id in `docs/spec/*.md` is a command in the binding table or in the *Command registry: unbound commands*. File names such as `fini.db` are not command ids.
- **R. Registry.** Every registry row has a blank Key and is absent from the binding table. Its *Appears in* names exactly the files that use the id, and at least one other file uses it.
- **B. 11's keys.** This covers every table in 11 that has a *Command* column: menu bar, Dock and context menus. Each key 11 shows in its *⌘ shortcut* or *Key* cell is converted from glyphs and must be a macOS binding of that same command here. Rows naming several commands (`fini.reply` / `reply_all` / `forward` with `R` / `A` / `F`) are matched by position. `fini.classify.*` matches every command with that prefix. A `system` item's key must be on the Kept or reserved macOS lists; the check does not test which system action it names.
- **Blank cells.** 11 defines a blank cell as "09 has no binding". So for each command in a menu-bar table, each kind of key bound here must be shown on at least one of its 11 rows: a modifier shortcut, and a single key or chord.
- `RESULT=PASS` requires `unknown_ids=0`, `registry_errors=0`, `menu_mismatch=0` and at least one menu key checked.

The check was tested against seeded faults. These made it report `RESULT=FAIL`, each naming its row:
- an unknown id in 05;
- Reply on `⌘T`;
- New Message with its `⌘N` cell blanked;
- Classify ▸ Important on `⇧C 5`;
- the message-row `R` / `A` / `F` reordered;
- a registry row given a key.

With 12's and 13's renames (*Changes other files must make*) applied to a copy, it reports `unknown_ids=0` and `RESULT=PASS`.

Output on this revision:

<!-- crossref-summary:begin -->
```
CROSSREF ids=177 unknown_ids=0 registry=37 registry_errors=0 menu_rows=204 menu_keys=176 menu_mismatch=0 RESULT=PASS
```
<!-- crossref-summary:end -->

The script was itself checked against ten seeded faults (a duplicate key, an undeclared Screener shadow, `Ctrl+Shift+0`, a `Ctrl+Alt` binding, `⌥⌘D`, `Cmd-H` rebound, a bare letter in compose text, a bare `G`, a `Ctrl+Alt` text binding, and Send on `Alt-Enter`); each one made it report `RESULT=FAIL` with the offending row.

## Changes other files must make

Under D29 these files defer to this one. Each item is an exact edit; none is made by this revision, because each file has its own author and reviewer.

### 02-accounts-providers.md

1. **REQ-PRV-10:** replace "(reached with `Tab` from the list or by clicking the banner)" with "(reached with `Ctrl-Tab`, Windows `F6`, from the list, or by clicking the banner; `Tab` in the list switches splits)". Add: "`Shift-R` in the list or reader also re-authenticates the account whose banner is showing." The command name `fini.reauth_account` and `R` = Reply elsewhere already match.
2. **Accounts, position paragraph:** replace "the `G 1`…`G 9` jumps" with "the `Cmd-1`…`Cmd-9` account filters".
3. **REQ-PRV-27:** replace "the `G 1`–`G 9` shortcuts" with "the `Cmd-1`–`Cmd-9` shortcuts", and in its Acceptance replace "makes `G 1` open B's inbox" with "makes `Cmd-1` filter the current view to B".

### 03-inbox-triage.md

1. **REQ-TRI-25:** replace "reverses the most recent triage action" with "reverses the most recent action on the one undo stack (triage actions, a send still in its undo-send hold, a discarded draft; CMP REQ-CMP-29, REQ-CMP-39)", and "(and `Cmd-Z`, the macOS standard)" with "(and `Cmd-Z` outside text fields)".
2. No key edits: 03 already names commands only, and every constraint it hands to 09 is met (see the coverage table).

### 06-attachments.md

1. **Strip key table and REQ-ATT-27 to REQ-ATT-31:** replace each key with its command name, keeping the key in brackets as "(key: 09)" if wanted: `fini.attachment.focus_strip` (Tab), `fini.attachment.leave` (Shift-Tab, Esc), `fini.attachment.next` / `previous` (→ / ←), `fini.attachment.quick_look` (Space, ⌘Y), `fini.attachment.open` (Enter), `fini.attachment.save` (⌘S), `fini.attachment.save_all` (⌥⇧⌘S), `fini.attachment.copy` (⌘C), `fini.attachment.reveal` (⌥⌘R); library `fini.go_to.attachments` (G F), `fini.attachment.toggle_layout` (V), `fini.attachment.show_duplicates` (I), `fini.attachment.show_source` (⌥Enter).
2. **Cross-file dependencies, 09 bullet:** mark it done ("09 carries the `AttachmentStrip` and `AttachmentLibrary` contexts").
3. Add one sentence: "On Windows, ⌘Y, ⌥⇧⌘S and ⌥⌘R have no shortcut (`Ctrl+Y` is Redo and `Ctrl+Alt` is AltGr); Space, the menus and `Ctrl+K` reach those commands."

### 11-menus.md

Applied; verified by `--crossref` (`menu_mismatch=0`). The non-key items, Pause Agents `⇧⌘.`, the Windows modifier-translation text and the REQ-MNU-13/15/16 Acceptance wording, were each checked against the current 11 and are met.

### 10-window-layout.md

1. **REQ-WIN-21:** "`Tab` and `⇧Tab` cycle focus between the visible panes" → "`Ctrl-Tab` and `Ctrl-Shift-Tab` (Windows `F6` / `Shift+F6`) cycle focus between the visible panes"; `Tab` in the list switches the Important/Other split.

### 12-settings.md

1. **Keyboard › Shortcut preset:** "Fini (Superhuman-style) / Gmail / Apple Mail" → "Fini / Superhuman" (`keyboard.preset` = `fini` | `superhuman`; KEY defines two presets).
2. **Keyboard › Sequence timeout:** default 1000 ms → 1500 ms (range 500–2000 ms unchanged).
3. **Show shortcut bar row:** applied. 12 names the command `fini.view.shortcut_bar` (`Cmd-Alt-/`), as 10 and 11 do; the setting key `view.footer` stays.

### 13-appearance.md

1. **The per-message toggle:** applied. 13 names the command `fini.view.original_colours` on `Cmd-Alt-Shift-D`, with no Windows key, matching the binding table and 11's View menu.

No change is needed in 04, 07, 08, 14 or 15: their keys already match this table. Both renames above are applied; `--crossref` reports `unknown_ids=0`.

## Decisions

- **D1. Single-letter triage keys, as in Superhuman.**
  - *Rejected:* modifier-only keys in the Apple Mail style (`Cmd-Ctrl-A` to archive). Too slow for triage to zero, and against the persona.
  - *Rejected:* Gmail's web set. It mostly overlaps with Superhuman already, and where the two differ Patrick's memory is Superhuman's.
- **D2. VISION's `U` = Undo, `Z` = Snooze, `H` = Metadata, over Superhuman's `Z` = Undo, `H` = Remind, `U` = Read.** VISION.md fixes these keys (decisions.md D20). The `superhuman` preset gives Superhuman's.
- **D3. A palette with tiered ranking and frecency** (Linear and Superhuman).
  - *Rejected:* pure fuzzy scoring (VS Code style). It ranks `Reply` and `Reply All` unpredictably for short queries.
  - *Rejected:* recency-only ordering. It hides commands the user has never run.
- **D4. `Cmd-0` = Unified and `Cmd-1`…`9` = account N** (decisions.md D23, D74).
  - *Rejected:* `Ctrl-1`…`9`. They switch Spaces on macOS.
  - *Rejected:* `Cmd-1`…`9` for views (11's draft). Views are reached by `G` chords, which Superhuman users already know.
  - *Rejected:* `G 1`…`G 9` (02's draft). A second way to do the same thing, and one fewer chord letter.
- **D5. A JSON keymap in Zed's shape.** GPUI already parses this keystroke syntax and context model, and Patrick knows the format from Allele.
  - *Rejected:* a settings-UI-only keymap; a TOML keymap.
- **D6. Chord prefixes `G` and `Shift-C` with a 1,500 ms window.**
  - *Rejected:* Vim-style unbounded pending state. It leaves the app in a mode the user cannot see.
  - *Rejected:* 1,000 ms. Too short for a first-week learner who reads the footer hint.
- **D7. Send always needs a modifier.**
  - *Rejected:* allowing single-key Send in a user keymap. A stray keystroke would send mail.
- **D8. Contexts form a tree with explicit fallback; text contexts block unmodified keys.** This makes "what does `J` do in Screener" answerable from the table, and keeps typing safe.
  - *Rejected:* a flat context list (the previous draft). It could not say whether Screener had `J`, and let `Cmd-Z` in a text field reach triage undo.
- **D9. Reclassify is `Shift-C` then `1`–`4`** (decisions.md D72). `C` stays Compose, as in Superhuman and Gmail.
  - *Rejected:* `C` then `1`–`4` (03's draft). It makes `C` a chord prefix and delays Compose by the chord timeout.
  - *Rejected:* bare `1`–`4`. Too easy to hit by accident, with no visible mode.
- **D10. `G A` = Agent Drafts, `G F` = attachment library** (decisions.md D73). 05, 09 and 11 already used `G A` for Agent Drafts; "Files" names the library.
- **D11. Windows exceptions are explicit and tested** rather than left to the mechanical rule. `Ctrl+Alt` and `Ctrl+Shift+digit` are unusable on many layouts.

## Limitations and how they are overcome

- **Non-US keyboard layouts.** `#`, `!`, `?`, `/`, `;` and `:` sit on different keys, or need `AltGr`, on many layouts. Overcome by binding by the character produced, not the physical key (REQ-KEY-18). Every such command is also in the palette and the menus.
- **WebView focus (if RDR picks WKWebView).** A WebView in the reader takes key events. Overcome by the RDR requirement that the reader forwards unhandled keys to GPUI. If the spike cannot meet it, `Reader` bindings fall back to the List focus model: the reader is never focused for keys.
- **Discoverability of single-letter keys and chords.** Overcome by the footer hints (WIN), the palette showing a shortcut on every row, and the `?` overlay.
- **Windows has no `Cmd` key, and `Ctrl+Alt` is AltGr.** Overcome by the mechanical mapping with an explicit exception column, checked by the script (REQ-KEY-17).
- **A system or third-party global shortcut can still shadow a Fini key** on a particular machine (for example a clipboard manager on `Cmd-Shift-V`). Fini cannot detect every one. Overcome by the reserved lists, Settings → Keyboard warnings, and `Cmd-K` reaching every command.

## Requirements

- **REQ-KEY-01** Every user-facing action is a named command reachable from the command palette, including actions that have no default key.
  Acceptance: A test lists all registered commands and finds each one when its exact title is typed into the palette.
- **REQ-KEY-02** The default keymap binds exactly the rows of this file's binding table, in the contexts listed, and nothing else.
  Acceptance: A test loads the `fini` preset and compares every binding to a fixture generated by `scripts/keymap-check.py --fixture` from the binding table, with zero differences on macOS and on Windows.
- **REQ-KEY-03** No two default bindings share the same keystroke in the same context, and no inner binding shadows a parent binding unless it is listed under *Deliberate overrides*.
  Acceptance: `scripts/keymap-check.py` reports `collisions=0` and `undeclared_shadows=0` for both presets on both platforms, including the `Screener`, `AgentDrafts`, `AgentDraftEdit`, `AttachmentLibrary`, `AttachmentStrip`, `Banner`, `QuoteBlock` and `Autocomplete` contexts.
- **REQ-KEY-04** No default binding uses a reserved shortcut, and every Kept shortcut resolves in every context only to its standard command.
  Acceptance: The script reports `reserved_hits=0` against the macOS and Windows reserved lists, and `kept_violations=0` after resolving each Kept keystroke (`Cmd-H`, `Cmd-Opt-H`, `Cmd-M`, `Cmd-Q`, `Cmd-W`, `Cmd-,`, `Cmd-Shift-/`, `Cmd-C/V/X`, `Cmd-Z`, `Cmd-Shift-Z` and the rest of the Kept table) in every context, with only `Cmd-Shift-C` in Compose and `Cmd-0` as declared overrides.
- **REQ-KEY-05** Single-key bindings (no modifier) never fire while a text context has focus, including through fallback to a parent context.
  Acceptance: Typing "ejsur#!?/g;:" into the compose body, the search box and the palette query inserts those characters and changes no thread state or view.
- **REQ-KEY-06** `E`, `S`, `U`, `J` and `K` act on the focused thread in List and Reader within one frame of the key press.
  Acceptance: With 1,000 threads loaded, `E` removes the row and focuses the next thread in under 16 ms of UI time, measured by the frame timer.
- **REQ-KEY-07** `G` and `Shift-C` start chords that resolve with the second key within 1,500 ms. After 300 ms the footer shows the valid continuations.
  Acceptance: `G` then `I` within 1 s opens Inbox. Holding after `G` shows the hint at 300 ms (±50 ms). `G` then nothing for 2 s returns to normal with no action.
- **REQ-KEY-08** A chord cancelled by `Esc`, timeout or an unmapped key discards the cancelling key instead of passing it on.
  Acceptance: With thread 5 focused, `G` then `J` (no `G J` chord exists) leaves focus on thread 5. The `J` is not passed on as Next thread.
- **REQ-KEY-09** `Cmd-K` opens the palette in every context, including text inputs, and captures the current selection, shown as "Acting on N threads".
  Acceptance: Select 3 threads, press `Cmd-K`, and the header shows "Acting on 3 threads". Running Done from it removes all three.
- **REQ-KEY-10** Palette results are ranked by the tier table plus frecency and context boosts, with alphabetical tie-break.
  Acceptance: A unit test with fixed usage history gives `sad` → Send and Done first, `rep` → Reply before Reply All, and identical order across 100 runs.
- **REQ-KEY-11** Palette aliases map other clients' terms onto Fini commands (`archive` → Done, `remind` → Snooze, `headers` → Metadata, `files` → Attachment library).
  Acceptance: Typing `archive` puts Done as the first result.
- **REQ-KEY-12** The palette shows the bound shortcut on every command row, taken from the active keymap on the active platform, user overrides included.
  Acceptance: After rebinding Done to `D` in `keymap.json`, the Done row shows `D`.
- **REQ-KEY-13** The palette returns results for any query within 16 ms with 2,000 indexed entries (commands, labels, accounts, saved searches).
  Acceptance: A benchmark over 2,000 synthetic entries reports p95 query time under 16 ms on an M1 machine.
- **REQ-KEY-14** `?` opens an overlay listing every active binding, grouped by category, with the focused context's section first. Typing filters it.
  Acceptance: Pressing `?` in the Reader shows the Reader-relevant section first, and typing "star" leaves only the Star rows.
- **REQ-KEY-15** The user keymap at the platform path overrides the preset per `(context, keystroke)`, and `null` unbinds.
  Acceptance: A file binding `"d": "fini.done"` in List and `"e": null` in Mail makes `D` mark done and `E` do nothing, with every other default unchanged.
- **REQ-KEY-16** Saving `keymap.json` applies it within 1 s without restart. A malformed file keeps the previous keymap and shows a banner naming the error line.
  Acceptance: Saving invalid JSON shows the banner with the line number, and the old bindings still work. Fixing it clears the banner within 1 s.
- **REQ-KEY-17** On Windows, bindings map `Cmd`→`Ctrl` and `Opt`→`Alt`, the explicit exceptions (rows marked `×`) take precedence, and no default uses `Ctrl+Alt`, `Win`, `Alt+letter`, `F10` or `Ctrl+Shift+digit`.
  Acceptance: The script generates the Windows keymap and reports `win_mechanical_mismatch=0`, `reserved_hits=0` against the Windows reserved list, and the exception count printed in its summary equals the number of `×` rows.
- **REQ-KEY-18** Bindings with no modifier match by the character produced by the active keyboard layout, not by physical key position.
  Acceptance: On a German layout, `Shift-ß` (which types `?`) opens the shortcut overlay.
- **REQ-KEY-19** Send, Send and Done, and Send later cannot be bound to a keystroke without a `Cmd` (Windows `Ctrl`) modifier. Such entries are rejected with a banner.
  Acceptance: A keymap entry `"s": "fini.send"` in Compose is ignored, and the banner says Send requires a modifier.
- **REQ-KEY-20** The `superhuman` preset differs from `fini` only in the bindings listed in the preset table.
  Acceptance: A test diffing the two presets finds exactly the five listed `Mail` keys changed (`Z`, `U`, `H`, `I`, `Shift-U`).
- **REQ-KEY-21** Settings → Keyboard records a new keystroke for any command, warns when it conflicts with another binding in the same context, shadows a parent binding, clashes with a chord prefix, or hits a reserved shortcut on either platform, and writes the result to `keymap.json`.
  Acceptance: Recording `S` for Mute warns "S is Star in Mail", recording `G` for anything warns "G starts a chord", and recording `Cmd-Opt-D` warns that macOS reserves it.
- **REQ-KEY-22** Every menu item that has a binding shows the same keystroke the keymap resolves for it, including user overrides.
  Acceptance: After rebinding Reply All to `Cmd-Opt-R`, the Message menu shows `⌥⌘R` beside Reply All.
- **REQ-KEY-23** `Cmd-0` shows the unified view and `Cmd-1`…`Cmd-9` filter the current view to the account at that position in the sidebar.
  Acceptance: With three accounts, `Cmd-2` in Important shows only the second account's Important threads, and `Cmd-0` shows all three again.
- **REQ-KEY-24** A key unbound in the focused context resolves in its parent context, up to `Global`, following the parent column of the context table.
  Acceptance: In the Screener, `J` moves to the next sender's thread and `E` marks the focused thread Done; in the AttachmentStrip, `E` marks the thread Done.
- **REQ-KEY-25** In text contexts, `Cmd-Z` and `Cmd-Shift-Z` (Windows also `Ctrl+Y`) undo and redo typing only, including during an undo-send hold; the shortcut list's filter is such a field, and the Edit menu's Undo and Redo do the same there (D274). `Cmd-A`, `Cmd-C` and `Cmd-X` select all, copy and cut the text of the field that has the cursor, by key and by the Edit menu, in every window with a field. Copy and Cut with nothing selected leave the clipboard as it is. In the signature editor they work by key; the Edit menu's Copy and Cut don't follow its selection (decisions.md D272).
  Acceptance: Type in a reply, archive another thread with the mouse, refocus the body and press `Cmd-Z`: the typing is undone and the thread stays archived. During an undo-send hold, `Cmd-Z` in the search box undoes typing and the send still goes out when the hold ends. In the search box, `Cmd-A` selects the query and no mail; the next letter takes its place.
- **REQ-KEY-26** `Esc` in a compose text field first closes an open suggestion list, then closes an inline composer and keeps its draft; in a compose window it does not close the window.
  Acceptance: With the recipient suggestion list open in an inline reply, the first `Esc` closes the list, the second closes the composer, and the thread row shows the draft marker.
- **REQ-KEY-27** In a focused quote block, `Space` expands or collapses the quote and `Delete` removes it; `Cmd-Z` in the body restores a removed quote.
  Acceptance: In a reply, `↓` past the last body line focuses the quote, `Space` expands it, `Delete` removes it, and `↑` then `Cmd-Z` brings it back unchanged.
- **REQ-KEY-28** `Tab` in the reader focuses the first attachment chip. The attachment strip binds `←`/`→` (move), `Space` and `Cmd-Y` (Quick Look the chip), `Enter` (open), `Cmd-S` (save the chip), `Cmd-C` (copy the file), `Cmd-Opt-R` (reveal) and `Shift-Tab`/`Esc` (back to the body); `Cmd-Opt-Shift-S` saves all attachments from the reader or the strip. The attachment library, opened with `G F`, binds `V`, `I`, `Space`, `Enter`, `⌥Enter`, `Cmd-S` and `Cmd-C` as in the table. `Space` and `Cmd-Y` mean the chip only while the strip has focus.
  Acceptance: In a message with three attachments, `Tab` focuses the first chip and `Space` opens Quick Look rather than scrolling the reader; with the body focused, `Space` scrolls a page and `Cmd-Y` previews all attachments; `G F` opens the library and `V` switches its layout without moving any thread.
- **REQ-KEY-29** The Agent Drafts queue is fully keyboard operable: `J`/`K` move, `Enter` approves (opens the draft as a provider draft in compose), `I` edits in place, `Delete` or `#` discards, and `Shift-Delete` rejects with a reason. No key in the queue sends.
  Acceptance: Starting from Inbox, `G A`, `J`, `Enter` opens the second agent draft in a composer using only the keyboard; `Cmd-Enter` pressed in the queue before that does nothing.
- **REQ-KEY-30** `Shift-R` in the list or reader re-authenticates the account whose sign-in has expired; with the account banner focused, `R` or `Enter` does the same. `R` elsewhere is always Reply. When no account in the window needs it, `Shift-R` opens nothing and says "No account needs to sign in again": it is one slip from `R`.
  Acceptance: With the Acme account in `needs_reauth`, pressing `Shift-R` in the inbox opens the Acme OAuth flow, and pressing `R` on a focused thread opens a reply.
- **REQ-KEY-31** `Cmd-Shift-.` (Windows `Ctrl+Shift+.`) toggles Pause all agents from any context (REQ-SEC-24). Until a pause stops an agent, the command is hidden and the key does nothing (REQ-MNU-08): nothing may say agents are paused when they are not.
  Acceptance: Pressing `Cmd-Shift-.` while typing in a reply pauses agents, the toolbar shows the paused indicator, and pressing it again resumes them.
- **REQ-KEY-32** Every `fini.*` command id named in any spec file is a command in this file's binding table or in its *Command registry: unbound commands*. Every key shown in a table of 11 is a binding in this table of the command that row names, and every kind of key bound here for a menu command is shown in 11. Keys in other files' prose are not checked mechanically, because prose does not tie a key to a command. Those files name commands instead (D29).
  Acceptance: `python3 scripts/keymap-check.py docs/spec/09-keyboard-commands.md --crossref` exits 0. It prints a `CROSSREF` line with `unknown_ids=0`, `registry_errors=0`, `menu_mismatch=0`, `menu_keys` above 0 and `RESULT=PASS`, matching the *crossref-summary* block under *Verification script*.
- **REQ-KEY-33** Editing an agent draft in place (`I` in Agent Drafts) uses the `AgentDraftEdit` text context, whose parent is `Global`. No Send command is reachable from it. `Cmd-Enter` (Windows `Ctrl+Enter`) runs `fini.agent_draft.approve_first`, which sends nothing and shows "Approve first: Esc, then Enter". `Esc` keeps the edit locally and returns to the queue, where Approve (`Enter`) is the only way forward (decisions.md D34, CMP REQ-CMP-35).
  Acceptance: In Agent Drafts, press `I`, type "thanks", then press `Cmd-Enter`. Nothing is sent and no provider draft is created, the "Approve first" hint shows, and the draft stays pending in the queue with "thanks" in its body. Typing `e`, `#` and `j` in the editor inserts those characters. `Esc` then `Enter` opens the edited draft in compose as a provider draft. `scripts/keymap-check.py` reports `agent_draft_send_reachable=0`.
- **REQ-KEY-34** `Enter` with the reading pane focused opens the inline reply, exactly as `R` does. `Enter` in the thread list still opens the thread (`fini.open`), so `Enter` twice from the list opens a thread and then replies to it. `List` and `Reader` are siblings under `Mail`, so neither shadows the other; a focused attachment chip (`AttachmentStrip`, a child of `Reader`) keeps `Enter` = open, declared under *Deliberate overrides* (D166).
  Acceptance: With a thread open and the reading pane focused, `Enter` opens the inline reply with the caret in its body, and `Esc` closes it. In the list, `Enter` opens the focused thread and opens no reply. `R` in the reading pane still opens the inline reply. With an attachment chip focused, `Enter` opens the file and no reply.

## References

- Superhuman, Speed Up With Shortcuts: https://help.superhuman.com/hc/en-us/articles/45191759067411-Speed-Up-With-Shortcuts
- Superhuman, Shortcuts and Cmd+K: https://help.superhuman.com/article/478-superhuman-command
- Superhuman, Desktop Shortcuts: https://help.superhuman.com/hc/en-us/articles/43658258433299-Desktop-Shortcuts
- Mimestream, keyboard shortcuts and shortcut sets (Default, Apple Mail, Gmail): https://mimestream.com/help/user-guide/keyboard-shortcuts
- Mimestream, navigating between messages: https://mimestream.com/help/user-guide/navigating-between-messages
- Linear, navigating Linear (command menu, `?`): https://linear.app/enablement/guide/navigating-linear
- Linear changelog, the command menu: https://linear.app/changelog/2019-12-18-new-command-menu
- Linear changelog, keyboard shortcuts help: https://linear.app/changelog/2021-03-25-keyboard-shortcuts-help
- Apple, Mac keyboard shortcuts: https://support.apple.com/en-us/102650
- Apple Mail keyboard shortcuts: https://support.apple.com/guide/mail/keyboard-shortcuts-mlhlb94f262b/mac
- Apple Human Interface Guidelines, keyboards: https://developer.apple.com/design/human-interface-guidelines/keyboards
- Apple, Cocoa text system default key bindings: https://developer.apple.com/library/archive/documentation/Cocoa/Conceptual/EventOverview/TextDefaultsBindings/TextDefaultsBindings.html
- Zed, key bindings (GPUI keymap format and contexts): https://zed.dev/docs/key-bindings
- Microsoft, keyboard shortcuts in Windows: https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec
- Microsoft, change the keyboard layout hotkeys (Ctrl+Shift+digit): https://support.microsoft.com/en-us/windows/manage-the-input-and-display-language-settings-in-windows-12a10cb4-8626-9b77-0ccb-5013e0c7c7a2
- AltGr and `Ctrl+Alt` on Windows: https://en.wikipedia.org/wiki/AltGr_key
