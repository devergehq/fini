# 11 — Menus (MNU)

Status: revised after review 1, 2026-12-10. Prefix `MNU`. Related: `09-keyboard-commands.md` (KEY, which owns every key binding, D29), `03-inbox-triage.md` (TRI, which owns every view and class name, D36), `10-window-layout.md` (WIN), `12-settings.md` (SET), `14-platform-architecture.md` (PLT). Design frames: `Menu Bar — App, File, Edit, View`, `Menu Bar — Go, Message, Mailbox, Window, Help`, `Context Menus — Message Row`.

## Context

A native Mac app is judged first by its menu bar. Apple Mail sets the conventions Mac users' fingers already know: ⌘R Reply, ⇧⌘R Reply All, ⇧⌘N Get New Mail, ⌥⌘U Raw Source. Mimestream is the reference for keeping those conventions in a Gmail client. Superhuman and Gmail add single-key triage (`E`, `S`, `J/K`, `G I`), which VISION.md makes Fini's primary input.

Fini's menus do two jobs:

1. **Discoverability.** Every command is in a menu, with its shortcut shown, so the menu bar plus Help › Search teaches the app.
2. **One command registry.** Each menu item is a GPUI `Action` named by its 09 command (`fini.done`), the same action the keymap, command palette, footer hints and context menus invoke. A command cannot exist in one surface and not the others.

### Where the shortcuts come from

**This file assigns no keys.** Every ⌘ shortcut and every single key or chord below is copied from 09's binding table (`fini` preset) for the named command, and every Windows shortcut is that table's Windows column. Where an item is a system one with no Fini command (Cut, Copy, Paste), the shortcut is the standard one 09's conflict tables keep. Menus read the live keymap at run time (REQ-MNU-05), so a user override or the `superhuman` preset changes what the menus show.

A command marked † is **not in 09's binding table** because 09 gives it no key. It has a name so the palette and menus can carry it, and it shows no shortcut. The few that 09 should still register are listed under Cross-file dependencies.

### Columns

- **Command** is the 09 command name (or `system` for an AppKit-provided item).
- **⌘ shortcut** is the modifier shortcut 09 gives the command. It is registered as the NSMenuItem key equivalent and works even while a text field has focus. When 09 gives a command two modifier bindings, the menu shows the first in 09's table order and the second still works.
- **Key** is the single key or chord 09 gives the command (default `fini` preset). It is never registered as a key equivalent (Decisions), works only in 09's non-text contexts (`Mail` and below), and is drawn in the menu item only when the item has no ⌘ shortcut.

A blank cell means 09 has no binding. Every command can still be reached from the command palette. "Enabled when" uses these condition terms:

| Term | Meaning |
|---|---|
| *selection* | One or more threads selected in the list, or a thread open in the reader |
| *single* | Exactly one thread selected or open |
| *compose* | A compose window or inline composer has focus |
| *reader* | A message is displayed |
| *online* | At least one account is reachable |

Compose-only items (Send, Attach, the Format menu) are disabled outside compose rather than hidden, so the menu's shape stays stable (Apple HIG). Items for features not yet shipped (Snooze, Snoozed, Send Later, Redirect) are **hidden**, not disabled, until the feature ships.

## App menu (Fini)

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| About Fini | `fini.about` † | | | always |
| Check for Updates… | `fini.check_updates` † | | | always |
| — | | | | |
| Settings… | `fini.settings` | ⌘, | | always |
| Accounts… | `fini.settings.accounts` † | | | always; opens Settings › Accounts |
| Make Fini the Default Mail App | `fini.make_default_mail_app` † | | | Fini is not the default `mailto:` handler |
| — | | | | |
| Pause Agents / Resume Agents | `agents.toggle_pause` | ⇧⌘. | | MCP server enabled; 08's global pause (REQ-AGT-35) |
| — | | | | |
| Services ▸ | `system` | | | system |
| — | | | | |
| Hide Fini | `app.hide` | ⌘H | | always |
| Hide Others | `app.hide_others` | ⌥⌘H | | always |
| Show All | `system` | | | always |
| — | | | | |
| Quit Fini | `app.quit` | ⌘Q | | always; if the outbox has unsent or held mail, 09's D76 quit choice applies |
| Quit and Keep Windows | `app.quit_keep_windows` | ⌥⌘Q | | always (an ordinary item below Quit; see Limitations) |

## File

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| New Message | `fini.compose` | ⌘N | `C` | at least one account |
| New Viewer Window | `fini.window.new_viewer` | ⌥⌘N | | always |
| Open Thread in New Window | `fini.open_in_window` | | `⌥⏎` | *single*, list focus (also by double-clicking a row) |
| Open in Window (pop out draft) | `fini.compose.pop_out` | ⇧⌘O | | *compose*, inline composer |
| — | | | | |
| Close Window | `window.close` | ⌘W | | a window is key (a compose window keeps its draft) |
| Close All | `window.close_all` | ⌥⌘W | | 2+ windows open |
| Save Draft | `fini.compose.save` | ⌘S | | *compose* |
| Discard Draft | `fini.compose.discard` | ⇧⌘⌫ | | *compose* |
| — | | | | |
| Attach Files… | `fini.compose.attach` | ⇧⌘A | | *compose* |
| Save Attachments… | `fini.attachment.save_all` | ⌥⇧⌘S | | *reader*, and the message has attachments |
| Quick Look Attachments | `fini.attachment.quick_look_all` | ⌘Y | | *reader*, and the message has attachments |
| — | | | | |
| Save As… (.eml or PDF) | `fini.save_as` | ⇧⌘S | | *single* |
| — | | | | |
| Add Account… | `fini.account.add` † | | | always |
| — | | | | |
| Page Setup… | `system` | ⇧⌘P | | *reader* (09's Kept list keeps `cmd-shift-p` for this item; no Windows key) |
| Print… | `fini.print` | ⌘P | | *reader* |

## Edit

The Edit menu lists only what Fini implements. GPUI has no native text view (14), so AppKit's text-system submenus are not free; the spelling items below are Fini's own, through `fini-platform`.

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Undo *\<action\>* | `fini.undo` (list, reader) / `text.undo` (text fields) | ⌘Z | `U` | the one undo stack is not empty (triage, a send in its hold, a discarded draft; only while no text field has the cursor, D274), or text undo is available in a text field (D77); the title names the action, for example "Undo Done", and is "Undo" in a text field |
| Redo | `fini.redo` / `text.redo` | ⇧⌘Z | | an undone action exists (in a text field: undone typing in that field, D274) |
| — | | | | |
| Cut | `system` | ⌘X | | text selection in an editable field |
| Copy | `system` (text) / `fini.copy_thread` (list, or the text selected in the message being read, REQ-RDR-37) | ⌘C | | text selection, or *selection* (copies subject, sender and link) |
| Paste | `system` | ⌘V | | an editable field has focus |
| Paste and Match Style | `text.paste_plain` | ⌥⇧⌘V | | *compose* text |
| Delete | text delete in a field; `fini.trash` in the list | | `⌫` | text selection, or *selection*. No key equivalent: a bare `⌫` key equivalent would fire while typing, so in the list it is 09's `List` binding only |
| Select All | `fini.select_all` (list, or the message being read, REQ-RDR-37) / text select-all (fields) | ⌘A | | always |
| — | | | | |
| Find ▸ Search Mail… | `fini.search` | ⌥⌘F | `/` | always (local cache or *online*) |
| Find ▸ Find in Message… | `fini.find` / `text.find` in compose | ⌘F | | *reader* or *compose* |
| Find ▸ Find Next | `fini.find_next` | ⌘G | `⏎` | an active find |
| Find ▸ Find Previous | `fini.find_previous` | ⇧⌘G | `⇧⏎` | an active find |
| — | | | | |
| Spelling ▸ Show Spelling and Grammar | `spelling.panel` | ⇧⌘; | | *compose* text |
| Spelling ▸ Check Document Now | `spelling.next` | ⌘; | | *compose* text |
| Spelling ▸ Check Spelling While Typing | `fini.compose.spellcheck_toggle` † | | | *compose*; check-marked, mirrors Settings `compose.spellcheck` |

**What each spelling item runs on.** All three go through `fini-platform`'s spell-check trait: `NSSpellChecker` on macOS (14's planned mechanism) and `ISpellChecker` on Windows. Check Spelling While Typing draws a dotted underline under each misspelt word in the compose body and subject, with suggestions in the word's context menu. Check Document Now selects the next misspelt word. Show Spelling and Grammar opens the system spelling panel (`NSSpellChecker.spellingPanel`) driven by the same trait; grammar checking is not offered (REQ-MNU-20).

**What is removed, and why.** Check Grammar, Substitutions, Transformations, Speech, AutoFill, Use Selection for Find and Jump to Selection need AppKit's text system, and Fini does not implement them in v1. AppKit adds "Start Dictation…" and "Emoji & Symbols" to any menu titled Edit; `fini-platform` suppresses both at launch by setting the `NSDisabledDictationMenuItem` and `NSDisabledCharacterPaletteMenuItem` user defaults to `true`. The system emoji viewer still works in compose (its shortcut is reserved for the system in 09), because GPUI text inputs accept text from it through `NSTextInputClient`.

## View

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Show Sidebar / Hide Sidebar | `fini.view.sidebar` | ⌃⌘S | | main window |
| Reader ▸ Right / Below / Off | `fini.view.reader_position` † | | | main window; radio items |
| Show Shortcut Bar / Hide Shortcut Bar | `fini.view.shortcut_bar` | ⌥⌘/ | | main window |
| — | | | | |
| Density ▸ Compact / Comfortable / Roomy | `fini.view.density` † | | | always; radio items |
| Appearance ▸ System / Light / Dark | `fini.view.theme` † | | | always; radio items |
| — | | | | |
| Show Metadata Panel | `fini.view.metadata` | ⌥⌘I | `H` | *reader* |
| All Headers | `fini.view.all_headers` | ⇧⌘H | | *reader* |
| Raw Source | `fini.view.raw_source` | ⌥⌘U | | *reader* |
| Load Remote Content | `fini.view.load_images` | ⇧⌘I | | *reader*, and the message has blocked remote content |
| Show Original Colours / Adapt Colours | `fini.view.original_colours` | ⌥⇧⌘D | | *reader*, dark mode, HTML message (13) |
| Expand All Messages | `fini.expand_all` | | `;` | *reader*, thread of 2+ messages |
| Collapse All Messages | `fini.collapse_all` | | `:` | *reader*, thread of 2+ messages |
| — | | | | |
| Make Text Bigger | `fini.view.zoom_in` | ⌘= | | *reader* or *compose* (13: reader and compose content only) |
| Make Text Smaller | `fini.view.zoom_out` | ⌘− | | *reader* or *compose* |
| Actual Size | `fini.view.zoom_reset` | ⌥⌘0 | | zoom is not 100 % |
| — | | | | |
| Enter Full Screen / Exit Full Screen | `window.full_screen` | ⌃⌘F | | a main or thread window is key |

## Go

The views are 03's, with 03's names (D36), and the chords are 09's (D73). There is no Critical item: Critical mail is the band pinned at the top of every inbox view (03). There is no Feed: 03's Marketing replaced it. Inbox and Important are one destination in 09 (the Critical band, then the Important split), so Go has one Inbox item.

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Command Palette… | `fini.palette` | ⌘K | | always |
| — | | | | |
| Inbox | `fini.go_to.inbox` | | `G I` | always |
| Other | `fini.go_to.other` | | `G O` | always; repeating cycles Other › Notifications › Marketing (03) |
| Notifications | `fini.go_to.notifications` | | `G N` | always |
| Marketing | `fini.go_to.marketing` | | `G P` | always |
| Screener | `fini.go_to.screener` | | `G Y` | the Screener is on for at least one account (SET) |
| Possibly Critical | `fini.go_to.possibly_critical` | | `W` | at least one possibly-critical item (03, REQ-TRI-39) |
| Starred | `fini.go_to.starred` | | `G S` | always |
| Snoozed | `fini.go_to.snoozed` | | `G Z` | hidden until snooze ships |
| Muted | `fini.go_to.muted` | | `G M` | always |
| Screened Out | `fini.go_to.screened_out` † | | | always |
| — | | | | |
| Drafts | `fini.go_to.drafts` | | `G D` | always |
| Sent | `fini.go_to.sent` | | `G T` | always |
| Outbox | `fini.go_to.outbox` | | `G Q` | always |
| Done — All Mail | `fini.go_to.all_mail` | | `G E` | always |
| Agent Drafts | `fini.go_to.agent_drafts` | | `G A` | MCP server enabled |
| Attachments | `fini.go_to.attachments` | | `G F` | always |
| Go to Label or View… | `fini.go_to.label` | | `G L` | always (no ⌘ shortcut: `⇧⌘L` is Send Later in compose) |
| — | | | | |
| All Accounts | `fini.account.all` | ⌘0 | | always |
| Account ▸ *each account, in position order* | `fini.account.n` | ⌘1 … ⌘9 | | the account exists; filters the current view to that account (D23, D74) |
| Next Account | `fini.account.next` | ⌥⌘→ | | 2+ accounts |
| Previous Account | `fini.account.previous` | ⌥⌘← | | 2+ accounts |
| — | | | | |
| Back | `fini.history.back` | ⌘[ | | navigation history exists |
| Forward | `fini.history.forward` | ⌘] | | forward history exists |
| — | | | | |
| Next Thread | `fini.next` | | `J` | list has more threads |
| Previous Thread | `fini.previous` | | `K` | not at the top |
| Next Message in Thread | `fini.next_message` | | `N` | *reader*, not the last message |
| Previous Message in Thread | `fini.previous_message` | | `P` | *reader*, not the first message |
| Open Thread | `fini.open` | | `⏎` | *single*, list focus |
| Back to List | `fini.back` | | `Esc` | *reader* focus |
| Next Split | `fini.next_split` | | `Tab` | list focus, in Inbox or Other |
| Previous Split | `fini.previous_split` | | `⇧Tab` | list focus, in Inbox or Other |
| Focus Next Pane | `fini.focus_next_pane` | ⌃Tab | | main window |
| Focus Previous Pane | `fini.focus_previous_pane` | ⌃⇧Tab | | main window |
| First Thread | `fini.first` | ⌘↑ | | list focus |
| Last Thread | `fini.last` | ⌘↓ | | list focus |

## Mailbox

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Sync All Accounts | `fini.sync_now` | ⇧⌘N | | *online* |
| Sync Account ▸ *each account* | `fini.sync_account` † | | | that account is online and authorised |
| Go Offline / Go Online | `fini.toggle_offline` † | | | always |
| — | | | | |
| Mark All as Read in View | `fini.mark_all_read` † | | | the view has unread threads; confirms above the bulk threshold |
| Mark All in View Done… | `fini.done_all_in_view` † | | | an inbox view with threads. Always confirms with a count, and **excludes the Critical band**: the dialog has an "Also mark the N Critical threads done" checkbox, off by default (REQ-TRI-27) |
| — | | | | |
| New Saved Search… | `fini.search.save` † | | | a search is active |
| Edit Saved Searches… | `fini.search.edit_saved` † | | | 1+ saved searches |
| Rules… | `fini.rules` † | | | always; opens Settings › Inbox & Triage › Rules |
| — | | | | |
| Empty Trash ▸ *each account* | `fini.empty_trash` † | | | that account's Trash is not empty; confirms |
| Empty Spam ▸ *each account* | `fini.empty_spam` † | | | that account's Spam is not empty; confirms |
| — | | | | |
| Account ▸ Re-authenticate… | `fini.reauth_account` | | `⇧R` | the selected account, or the account whose banner is showing; always enabled (highlighted when auth has expired) |
| Account ▸ Full Resync… | `fini.account.resync` † | | | the selected account, *online* |
| Account ▸ Pause Sync / Resume Sync | `fini.account.toggle_sync` † | | | the selected account |
| Account ▸ Revoke Access and Remove… | `fini.account.remove` † | | | the selected account; destructive, confirms with the account address |
| — | | | | |
| Sync Status… | `fini.sync_status` † | | | always; opens per-account sync details (Gmail history ID or Graph delta age, errors) |

## Message

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Send | `fini.send` | ⌘⏎ | | *compose*, a recipient and an account selected; never available to MCP. 09's Apple Mail alternate `⇧⌘D` also sends |
| Send and Done | `fini.send_and_done` | ⇧⌘⏎ | | as Send, and the draft is a reply |
| Send Later… | `fini.send_later` | ⇧⌘L | | hidden until send-later ships (09 marks it Later); *compose* only |
| — | | | | |
| Reply | `fini.reply` | ⌘R | `R` | *single* |
| Reply All | `fini.reply_all` | ⇧⌘R | `A` | *single*, and the message has 2+ recipients |
| Forward | `fini.forward` | ⇧⌘F | `F` | *single* |
| Forward as Attachment | `fini.forward_as_attachment` † | | | *single* |
| Redirect… | `fini.redirect` † | | | hidden until CMP supports redirect |
| — | | | | |
| Choose From Address… | `fini.compose.from` | ⇧⌘M | | *compose* |
| Show Cc Field | `fini.compose.cc` | ⇧⌘C | | *compose* |
| Show Bcc Field | `fini.compose.bcc` | ⇧⌘B | | *compose* |
| — | | | | |
| Done | `fini.done` | | `E` | *selection* in an inbox view |
| Move to Inbox | `fini.undone` | | `⇧E` | *selection* not in the inbox |
| Star / Unstar | `fini.star` | ⌥⌘S | `S` | *selection* |
| Mark as Read / Mark as Unread | `fini.toggle_read` | ⇧⌘U | `⇧U` | *selection* |
| Mute Thread / Unmute Thread | `fini.mute` | | `⇧M` | *selection* |
| Snooze… | `fini.snooze` | | `Z` | hidden until snooze ships |
| — | | | | |
| Label… | `fini.label` | | `L` | *selection* |
| Move to… | `fini.move` | | `V` | *selection* |
| Classify ▸ Critical | `fini.classify.critical` | | `⇧C 1` | *selection* (03's Reclassify…) |
| Classify ▸ Important | `fini.classify.important` | | `⇧C 2` | *selection* |
| Classify ▸ Notifications | `fini.classify.notification` | | `⇧C 3` | *selection* |
| Classify ▸ Marketing | `fini.classify.marketing` | | `⇧C 4` | *selection* |
| Classify ▸ Always for This Sender | `fini.classify.sender` | | `⇧C S` | *single*; applies the thread's class to the sender's or List-Id's future mail (REQ-TRI-15) |
| Screener ▸ Allow Sender… | `fini.screener.allow` | | `Y` | *selection* from a sender waiting in the Screener; asks which class the sender's mail goes to: Important (default), Notifications or Marketing (03) |
| Screener ▸ Screen Out Sender | `fini.screener.block` | | `N` | *selection* from a sender waiting in the Screener |
| Mark as Spam | `fini.spam` | ⇧⌘J | `!` | *selection* |
| Move to Trash | `fini.trash` | ⌘⌫ | `#` | *selection* |
| — | | | | |
| Unsubscribe… | `fini.unsubscribe` † | | | *single*, and the message has a `List-Unsubscribe` header |
| Create Rule from Message… | `fini.rule_from_message` † | | | *single* |
| — | | | | |
| Approve Agent Draft (open in compose) | `fini.agent_draft.approve` | | `⏎` | an agent draft is selected in Agent Drafts; opens it as a provider draft for human review and send |
| Edit Agent Draft | `fini.agent_draft.edit` | | `I` | an agent draft is selected; edits it in place, and it stays in the queue |
| Discard Agent Draft | `fini.agent_draft.discard` | | `⌫` / `#` | an agent draft is selected; reports `discarded` (D81) |
| Reject Agent Draft with Reason… | `fini.agent_draft.reject` | | `⇧⌫` | an agent draft is selected; asks for a reason (optional text field), then reports the outcome `rejected` with that reason to the authoring agent (D81) |
| — | | | | |
| Copy Message-ID | `fini.copy_message_id` | ⌥⇧⌘C | | *single* |
| Copy Link to Message (Gmail web) | `fini.copy_gmail_link` | ⌥⌘L | | *single*, Gmail account |
| Open in Gmail | `fini.open_in_gmail` | ⌥⌘G | | *single*, Gmail account |

The Done row has no ⌘ shortcut. ⌘⏎ is Send in compose, and binding it to Done elsewhere would make a mis-focused keystroke archive a thread instead of sending a reply. 09 binds Done to `E` only; ⌘E keeps its Cocoa meaning.

## Format

Shown between Message and Window, as in Apple Mail (D90). Compose writes Markdown (05), so each item inserts or wraps Markdown syntax.

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Bold | `fini.compose.bold` | ⌘B | | *compose* body |
| Italic | `fini.compose.italic` | ⌘I | | *compose* body |
| Insert Link… | `fini.compose.link` | ⇧⌘K | | *compose* body |
| — | | | | |
| Quote Level ▸ Increase | `fini.compose.quote_increase` † | | | *compose* body; adds `> ` to the selected lines |
| Quote Level ▸ Decrease | `fini.compose.quote_decrease` † | | | *compose* body, selected lines start with `>` |
| — | | | | |
| Plain Text Only | `fini.compose.plain_text` | ⇧⌘T | | *compose*; check-marked when on (REQ-CMP-18) |
| Show HTML Preview | `fini.compose.preview` | ⌥⌘P | | *compose* (REQ-CMP-18) |

## Window

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Minimize | `window.minimize` | ⌘M | | a window is key |
| Minimize All | `window.minimize_all` | ⌥⌘M | | a window is open |
| Zoom | `system` | | | a window is key |
| Fill / Centre / Move & Resize ▸ (system, macOS 15) | `system` | system | | a window is key |
| — | | | | |
| Message Viewer | `fini.window.viewer` † | | | always; focuses the frontmost viewer, or opens one (no ⌘0: that is All Accounts) |
| Agent Activity | `fini.window.agent_activity` | ⌥⌘A | | always |
| Agent Drafts Review | `fini.go_to.agent_drafts` | | `G A` | MCP server enabled |
| Sync Activity | `fini.window.sync_activity` | ⌥⌘Y | | always |
| — | | | | |
| Bring All to Front | `system` | | | always |
| *open windows list* | `system` | | | |

## Help

| Item | Command | ⌘ shortcut | Key | Enabled when |
|---|---|---|---|---|
| Search (system field) | `system` | ⇧⌘/ | | always (09 conflict table: kept) |
| Fini Help | `fini.help` † | | | always |
| Keyboard Shortcuts | `fini.shortcuts` | ⌘/ | `?` | always; opens the Keyboard Shortcuts Overlay |
| Connect an Agent (MCP Guide) | `fini.help.mcp` † | | | always |
| What's New in Fini | `fini.help.whats_new` † | | | always |
| Use Fini with Your Phone | `fini.help.phone` † | | | always; explains pairing with the Gmail mobile app, Fini's mobile companion (REQ-USR-20, D125) |
| — | | | | |
| Report an Issue… | `fini.report_issue` † | | | always; pre-fills app version and OS, never mail content |
| Export Diagnostics… | `fini.export_diagnostics` † | | | always; logs with addresses and subjects redacted (SEC) |

## Dock menu

Set with GPUI `cx.set_dock_menu`. The system adds the open-windows list and Options, Show All Windows, Hide and Quit.

| Item | Command | Enabled when |
|---|---|---|
| New Message | `fini.compose` | at least one account |
| New Viewer Window | `fini.window.new_viewer` | always |
| Sync All Accounts | `fini.sync_now` | *online* |
| Go Offline / Go Online | `fini.toggle_offline` † | always |
| Pause Agents / Resume Agents | `agents.toggle_pause` | MCP server enabled |
| — | | |
| *one line per account needing attention*, for example "Acme: sign-in expired" (click re-authenticates) | `fini.reauth_account` | shown only when an account is in an error or auth-expired state |

The Dock badge (count source set in SET › General) and the menu agree: an account that needs re-auth appears in the Dock menu as well as in the sidebar.

## Context menus

Context menus contain only actions that apply to the clicked object, grouped as Apple's HIG recommends: most frequent first, destructive last. Right-clicking a row that is not in the selection selects it first, as Finder does. The Key column is 09's binding for the command, drawn as a hint.

### Message row (list)

The order follows the design frame Context Menus — Message Row (D150): open first, then triage, reply, the sender and message details, and the destructive pair last.

| Item | Command | Key | Notes |
|---|---|---|---|
| Open | `fini.open` | `⏎` | *single* only |
| Open in New Window | `fini.open_in_window` | `⌥⏎` | *single* only |
| — | | | |
| Done | `fini.done` | `E` | label reads "Done (n)" for multi-selection |
| Star / Unstar | `fini.star` | `S` | |
| Mark as Read / Unread | `fini.toggle_read` | `⇧U` | |
| Mute | `fini.mute` | `⇧M` | |
| Move to… (opens the Label list, REQ-TRI-52) | `fini.move` | `V` | |
| Label… (opens the Label list, REQ-TRI-51) | `fini.label` | `L` | |
| — | | | |
| Reply / Reply All / Forward | `fini.reply` / `reply_all` / `forward` | `R` / `A` / `F` | *single* only |
| — | | | |
| Classify ▸ Critical / Important / Notifications / Marketing | `fini.classify.*` | `⇧C 1` … `⇧C 4` | |
| From *sender* ▸ Show All from Sender, Allow Sender…, Screen Out Sender, Unblock Sender, Create Rule… | `fini.search` (prefilled), `fini.screener.allow`, `fini.screener.block`, `fini.screener.unblock`, `fini.rule_from_message` † | —, `Y`, `N`, —, — | Allow and Screen Out only when the sender waits in the Screener; Unblock only when the sender is blocked (Screened Out, D171) |
| Show Metadata | `fini.view.metadata` | `H` | *single* |
| Copy Message Link | `fini.copy_gmail_link` | `⌥⌘L` | *single* |
| Copy Message-ID | `fini.copy_message_id` | | *single* |
| Copy Sender Address | `fini.copy_sender` † | | |
| — | | | |
| Mark as Spam | `fini.spam` | `!` | |
| Move to Trash | `fini.trash` | `#` | destructive, last |

### Agent draft row (Agent Drafts)

| Item | Command | Key | Notes |
|---|---|---|---|
| Approve (open in compose) | `fini.agent_draft.approve` | `⏎` | opens the draft for human review and send |
| Edit | `fini.agent_draft.edit` | `I` | edits in place; stays in the queue |
| Reject with Reason… | `fini.agent_draft.reject` | `⇧⌫` | asks for an optional reason; reports `rejected` (D81) |
| Discard | `fini.agent_draft.discard` | `⌫` / `#` | reports `discarded` |

### Attachment (reader chip or attachment library)

| Item | Notes |
|---|---|
| Quick Look | Space also works (ATT) |
| Open | default app |
| Open With ▸ | Launch Services list |
| — | |
| Save to Downloads | to the folder set in SET › General |
| Save As… | |
| Save All Attachments… | the message has 2+ attachments |
| Copy | file onto the pasteboard |
| Share ▸ | macOS share sheet |
| — | |
| Forward Attachment… | new compose with the file attached |
| Show in Attachment Library | ATT |
| Show File Details | MIME type, size, SHA-256, and a scan result per ATT safety rules |

### Account (sidebar account row)

| Item | Notes |
|---|---|
| Show Only This Account | the same as ⌘1–⌘9 (`fini.account.n` at the account's position) |
| Sync Now | |
| Pause Sync / Resume Sync | |
| — | |
| Compose from This Account | |
| Account Colour ▸ (the eight account colours of 13) | |
| — | |
| Re-authenticate… | highlighted when auth has expired |
| Account Settings… | opens Settings › Accounts with this account selected |
| — | |
| Revoke Access and Remove… | destructive, confirms |

### Other context menus

- **Link in a message:** Open Link, Open in Background, Copy Link, and Show Real Address (reveals the `href` when it differs from the link text; SEC).
- **Sidebar view:** Mark All as Read, Mark All in View Done… (excludes the Critical band unless included, as in Mailbox), and Hide View from Sidebar (not offered on Inbox).
- **Recipient token in compose:** Copy Address, Edit, Remove, and Send from Alias ▸.
- **Misspelt word in compose:** up to five suggestions, Ignore Spelling, Learn Spelling.

## Dynamic menu state

These items change their title or check state at run time:

| Item | What changes | Driven by |
|---|---|---|
| Edit › Undo *\<action\>* | title ("Undo Star", "Undo Done") | the top of the triage undo stack, or text undo in *compose* |
| View › Show/Hide Sidebar, Show/Hide Shortcut Bar | title | pane visibility |
| Message › Star/Unstar, Mute/Unmute, Mark as Read/Unread | title | the state of the *selection* (when mixed, the action that applies to most) |
| App and Dock › Pause/Resume Agents | title | 08's global pause |
| View › Reader ▸, Density ▸, Appearance ▸ | radio check | the current setting |
| Edit › Spelling ▸ Check Spelling While Typing, Format › Plain Text Only | check | the setting or the draft |
| Go › Account ▸, Mailbox › Sync Account ▸, Empty Trash ▸, Empty Spam ▸, Dock account lines | items | accounts added, removed, reordered or changing health |

How: GPUI builds NSMenu from `cx.set_menus`, and its `MenuItem` carries a name and an action but no checked state. Fini therefore:

1. **Rebuilds** the menus with `cx.set_menus` whenever any driver in the table changes, coalesced to at most one rebuild per frame. Titles are part of each rebuild. Menus are small, so this is cheap.
2. **Draws checks** through `fini-platform`: right after each rebuild it walks `NSApp.mainMenu`, finds the items whose action is a radio or check command, and sets `NSMenuItem.state` to on or off. On Windows, where GPUI draws the `≡` menu itself, Fini's menu renderer draws the check mark.
3. **Falls back** if the walk cannot find an item (for example after a GPUI change): the radio item's title carries a leading "✓ ", so the state is still visible. A test (REQ-MNU-18) fails if the fallback is ever used in CI.

## Windows mapping

Windows has no global menu bar. Zed's Windows build sets the pattern Fini follows.

- **Menu button.** A `≡` button at the left of the 44 pt titlebar band opens the same menu tree as a drop-down: File, Edit, View, Go, Mailbox, Message, Format, Window and Help, with the App menu's items folded in. Pressing and releasing `Alt` alone opens it, and each top-level menu has an underlined access key (`Alt+F` File, `Alt+E` Edit, `Alt+V` View, `Alt+G` Go, `Alt+B` Mailbox, `Alt+M` Message, `Alt+O` Format, `Alt+W` Window, `Alt+H` Help). 09 reserves every `Alt+letter` for menu access keys, so none of these clashes with a binding. `F10` is not used: 09 lists it as never bound.
- **Modifier translation.** No Windows default uses `Ctrl+Win` or `Ctrl+Alt`; every `⌃⌘` and `⌥⌘` binding has an explicit Windows key in KEY's table. The rule for the rest is 09's: `Cmd` → `Ctrl`, `Opt` → `Alt`, `Shift` → `Shift`; single keys and chords are unchanged.
- **KEY's table is authoritative for every row.** Each menu item shows the Windows column of 09's binding table for its command, and shows nothing where that column is "—". 11 adds no exception of its own. Rows worth knowing:

| macOS | Windows | Reason (09) |
|---|---|---|
| ⌃⌘S Show Sidebar | Ctrl+Shift+E | `Ctrl+Win` is the shell's; `Ctrl+Shift+S` is Save As and `Ctrl+Shift+B` is Bcc (D78) |
| ⌃⌘F Full Screen | F11 | Windows convention |
| ⌘⏎ Send / ⇧⌘D Send | Ctrl+Enter / Ctrl+Shift+D | mechanical |
| ⌥⌘U Raw Source | Ctrl+U | view-source convention; avoids `Ctrl+Alt` |
| ⌥⌘F Search Mail | Ctrl+E | Outlook convention |
| ⌥⌘0 Actual Size | Ctrl+Shift+Backspace | `Ctrl+Shift+0` is a layout hotkey (D78) |
| ⌥⌘→ / ⌥⌘← Next / Previous Account | Ctrl+PageDown / Ctrl+PageUp | tab-switch convention |
| ⌥⌘N New Viewer Window | Ctrl+Shift+N | avoids `Ctrl+Alt` |
| ⇧⌘N Sync All Accounts | F9 | Outlook Send/Receive |
| ⌃Tab / ⌃⇧Tab Focus Next / Previous Pane | F6 / Shift+F6 | Windows pane convention |
| ⌘[ / ⌘] Back / Forward | Alt+← / Alt+→ | browser convention |
| ⌘↑ / ⌘↓ First / Last Thread | Ctrl+Home / Ctrl+End | Windows convention |
| ⌘H Hide, ⌥⌘H Hide Others, ⌘M Minimize | not present / system | no Windows equivalent |
| ⇧⌘P Page Setup… | none | Kept macOS system shortcut only; `Ctrl+Shift+P` is `fini.compose.preview` |

- **Item moves:**
  - About moves to Help.
  - Settings becomes File › Options… (`Ctrl+,`).
  - Quit becomes File › Exit (`Ctrl+Q`).
  - Hide, Hide Others, Show All, Services and Quit and Keep Windows are dropped.
  - Window › Minimize, Minimize All and Zoom are left to the system caption buttons.
- **Command palette (`Ctrl+K`)** is the primary discovery surface on Windows. It lists every menu item with its Windows shortcut, so nothing is reachable only through the menu tree.
- **Context menus** are identical, drawn by GPUI with Windows 11 styling (Fluent, 8 pt radius).

## Conflict check

Every ⌘ shortcut, single key and chord in this file is a binding in 09's table for the named command, so 09's checks cover it: no duplicate in a context and nothing reserved (REQ-KEY-03, REQ-KEY-04, and `scripts/keymap-check.py`). The review's collisions are resolved as follows:

| Old 11 shortcut | Collision | Now (from 09) |
|---|---|---|
| ⌥⌘D Agent Drafts Review | macOS Dock hiding (09: never bound) | Window › Agent Drafts Review shows `G A` (D79) |
| ⌥⌘→ / ⌥⌘← Expand / Collapse All | 09's Next / Previous Account | Expand / Collapse are `;` / `:`; ⌥⌘→ / ⌥⌘← are Next / Previous Account |
| ⇧⌘L Go to Label or View | 09's Send Later in compose | Go to Label or View is `G L` only; ⇧⌘L appears only on Send Later, a compose-only item |
| ⌘1–⌘9 views, ⌃1–⌃9 accounts, ⌘0 Message Viewer | D23 and 09 (⌃digits switch Spaces) | ⌘0 All Accounts, ⌘1–⌘9 accounts; views on `G` chords; Message Viewer has no key (D74) |
| `⌥⌘S`, `⇧⌘U`, `⇧⌘J`, `⌘⌫`, `⌥⌘I`, `⇧⌘H`, `⌥⇧⌘D`, `⌘[`, `⌘]`, `⌥⌘N`, `⇧⌘S`, `⌘Y`, `⌘/`, `⌥⌘/`, `⌥⌘A`, `⌥⌘Y`, `⌥⌘G`, `⌥⌘L`, `⌥⇧⌘C`, `⌥⌘W`, `⌘J` | not in 09 at the time of review | 09 now binds all of them except `⌘J`, to the same items (Star, Read, Spam, Trash, Metadata, All Headers, Original Colours, Back, Forward, New Viewer Window, Save As, Quick Look Attachments, Keyboard Shortcuts, Shortcut Bar, Agent Activity, Sync Activity, Open in Gmail, Copy Link, Copy Message-ID, Close All). Jump to Selection (`⌘J`) is removed |
| `G C`, `G F` Feed, `G M` All Mail, `G E` Screener, `G N` Notifications, `X` / `⇧F` Screener, `⇧C` Mark as Critical, `M` Mute | not 09's | 09's chords (`G P` Marketing, `G E` All Mail, `G Y` Screener, `G N` Notifications, `G M` Muted, `G F` Attachments), Screener `Y` / `N` (D71), Classify `⇧C 1`–`4` and `⇧C S` (D72), Mute `⇧M` (D70) |

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Key ownership | 11 copies 09's keys for named commands and assigns none (D29) | Menu-defined shortcuts (they drifted from 09: 21 ⌘ shortcuts and 6 chords existed nowhere else) |
| Shortcut base | Apple Mail ⌘ conventions plus Superhuman/Gmail single keys, as 09 chose them | Gmail keys only (Mac users expect ⌘R); Superhuman's full set (several of its ⌘ keys clash with macOS) |
| Menu model | Every menu item is a GPUI `Action` shared with palette, keymap and footer | Separately defined NSMenu items (they drift from the keymap, and a rebound key would show stale in menus) |
| Single keys in menus | Drawn only when the item has no ⌘ shortcut; never registered as key equivalents; dispatched by GPUI keymap contexts | Registered as NSMenuItem key equivalents (AppKit would fire them while typing, so typing "e" in a reply would archive the thread) |
| Done and ⌘⏎ | No ⌘ shortcut for Done; ⌘⏎ is Send only | ⌘⏎ for Done outside compose (one misplaced focus sends or archives the wrong thing) |
| Menu set and order | Fini, File, Edit, View, Go, Mailbox, Message, Format, Window, Help: Apple Mail's order with Go added after View (D90) | The brief's nine menus with no Format (compose formatting commands would have no menu); Format after Mailbox with Mailbox after Message (Format would not sit next to Message, where Apple Mail puts it) |
| Edit menu text features | Only what Fini implements: Check Spelling While Typing; AppKit's auto-added Dictation and Emoji items suppressed | Listing AppKit's Spelling, Substitutions, Transformations, Speech and AutoFill submenus (GPUI has no NSTextView, so they would be dead items) |
| Views in Go | 03's views and names (D36) | Critical and Feed views (03 rejects a Critical tab; Feed is 03's Marketing) |
| Go shortcuts | `⌘0` all accounts, `⌘1`–`⌘9` accounts; views by `G` chords (D23, D74) | `⌘1`–`⌘9` for views (Apple Mail's favourites), because D23 fixed accounts on them; `⌃1`–`⌃9`, because they switch Spaces |
| Shortcut overlay grouping | REQ-KEY-14's categories (09) | Grouped by the menus (09 owns the overlay) |
| Unshipped features | Hidden | Disabled with "coming soon" (the menu promises what is not there, against *calm*) |
| Windows menus | `≡` drop-down plus command palette, every shortcut from 09's Windows column | Classic Win32 menu bar (looks dated next to a custom titlebar); a separate 11 exception table (it contradicted 09) |
| Dynamic state | Rebuild per change plus check marks set through `fini-platform` | Static titles ("Toggle Sidebar"), which lose the Mac convention of naming the next action |

## Limitations and how they are overcome

- **GPUI menus are a thin wrapper over NSMenu with no checked state.** Titles and items that depend on state need rebuilding, and radio items need checks. Overcome: see Dynamic menu state (rebuild per change, checks set through `fini-platform`, a visible fallback).
- **No alternate (⌥) items.** NSMenuItem's `isAlternate` is not exposed by GPUI. Overcome: Close All, Minimize All and Quit and Keep Windows are ordinary items listed below their primary item, with 09's shortcuts.
- **No AppKit text system.** Spelling, substitutions and the rest of AppKit's text submenus are not free in GPUI. Overcome: only spelling is offered, through `fini-platform`'s `NSSpellChecker` / `ISpellChecker` trait, and AppKit's auto-added items are suppressed.
- **A shortcut collision with another app** (a global hotkey from a utility) cannot be detected for every user. Overcome: 09 keeps a checked list of macOS-reserved combinations, Settings › Keyboard flags user bindings that hit them, and every action remains reachable from the palette.
- **Chords (`G I`) cannot be drawn by NSMenu as key equivalents.** Overcome: the chord is drawn as hint text on the item when it has no ⌘ shortcut, and chords appear in the footer, the palette and the Keyboard Shortcuts Overlay.

## Requirements

- **REQ-MNU-01** The macOS menu bar contains exactly these top-level menus in order: Fini, File, Edit, View, Go, Mailbox, Message, Format, Window, Help.
  Acceptance: Reading `NSApp.mainMenu` through the accessibility API returns those ten titles in that order.
- **REQ-MNU-02** Every menu item in this file's tables is present and bound to the named command, and its ⌘ shortcut is exactly the modifier binding 09's active keymap resolves for that command (or 09's "Kept" system shortcut); an item whose command has no modifier binding in 09 shows none.
  Acceptance: An integration test enumerates the menu tree and, for every item, compares its key equivalent with the keymap's resolved binding for its command; it finds zero differences, and every item's command appears in the palette with the same shortcut.
- **REQ-MNU-03** Each menu item's enabled state matches its "Enabled when" rule. An item that the app or any window does itself (D252) is enabled from every window of Fini, and one that the app does also with none open; Select All, Copy and Cut (D272) and Paste, Undo and Redo (D273) also work in Settings; every other item needs a mail window in front.
  Acceptance: A table-driven test builds one fixture state per condition term (*selection* with 0, 1 and 3 threads; *single*; *compose* inline and in a window; *reader* with and without a displayed message; *online* true and false; plus each item-specific condition such as "2+ recipients" and "has attachments") and, for every state, asserts the enabled flag of every row in this file's menu tables against the expected value generated from the "Enabled when" column; it reports zero mismatches.
- **REQ-MNU-04** Single-key and chord bindings fire only in 09's non-text contexts (`Mail` and below) and never while a text field, composer or search field has focus.
  Acceptance: Typing "es" in a reply body inserts "es" and leaves the thread in the inbox and unstarred.
- **REQ-MNU-05** Menu shortcuts are read from the live keymap, so rebinding a command in Settings › Keyboard updates the menu immediately.
  Acceptance: Rebind Reply from ⌘R to ⌥⌘R: the Message menu shows ⌥⌘R next to Reply without relaunch, and ⌘R no longer replies.
- **REQ-MNU-06** Edit › Undo names the last action ("Undo Done", "Undo Star"), Edit › Redo the one it would do again ("Redo Done"), and reverses it through the triage undo stack when the list or reader has focus.
  Acceptance: Press `E` on a thread, open the Edit menu: the item reads "Undo Done"; choosing it returns the thread to the inbox in Gmail.
- **REQ-MNU-07** Send exists only in the Message menu and compose context and is never exposed as an MCP tool or palette command callable by an agent.
  Acceptance: The MCP `tools/list` response contains no send, forward or redirect tool, and the Send action's handler rejects any invocation whose origin is not a human UI event.
- **REQ-MNU-08** Items for unshipped features (Snooze, Snoozed, Send Later, Redirect, Empty Trash, Empty Spam) are absent from menus, the palette and context menus until their feature flag is enabled. So are the commands with nothing behind them yet: Pause Agents, Quit and Keep Windows, Print, Save As, All Headers, Go to Label or View, Mark All as Read in View, Edit Saved Searches, Rules, Create Rule, Account ▸ Full Resync and Pause Sync, Forward as Attachment, Unsubscribe, the four Agent Draft items, Quote Level, Find in a draft, the spelling panel and Check Document Now, Message Viewer, Agent Activity, the attachment strip's layout, source and duplicates keys, and all of Help but Keyboard Shortcuts and the phone help. They are absent from the shortcut list and the footer too, and their keys do nothing. Each comes back when it works.
  Acceptance: In an MVP build, searching the menu tree and the palette for "Snooze" and "Send Later" returns no results.
- **REQ-MNU-09** The Dock menu offers New Message, New Viewer Window, Sync All Accounts, Go Offline/Online, Pause/Resume Agents (hidden until a pause works, REQ-KEY-31), and one line per account in an error or auth-expired state. Its items work with Fini in the background and with no window open (D252).
  Acceptance: With the Acme token revoked, right-clicking the Dock icon shows "Acme: sign-in expired", and clicking it opens the Acme OAuth flow.
- **REQ-MNU-10** The message-row context menu contains the items in the message-row table in that order, applies to the whole selection, and selects the clicked row first if it was not selected.
  Acceptance: With threads A and B selected, right-clicking C selects only C, and the menu's Done item reads "Done"; right-clicking A instead shows "Done (2)".
- **REQ-MNU-11** The attachment context menu offers Quick Look, Open, Open With, Save to Downloads, Save As, Save All (2+ attachments), Copy, Share, Forward Attachment, Show in Attachment Library and Show File Details.
  Acceptance: Right-clicking an attachment chip on a message with three attachments shows all eleven items; on a message with one attachment, Save All is absent.
- **REQ-MNU-12** The account context menu offers Show Only This Account, Sync Now, Pause/Resume Sync, Compose from This Account, Account Colour, Re-authenticate, Account Settings and Revoke Access and Remove, with Revoke requiring typed confirmation of the account address. Confirming it does what Settings › Accounts › − does (REQ-SEC-28), and the window says how it ended. From the menu bar or the palette, Re-authenticate and Revoke act on the one account shown; with several shown, Revoke opens Settings › Accounts, and so does Re-authenticate when no account needs it.
  Acceptance: Choosing Revoke Access and Remove shows a dialog whose Remove button stays disabled until the exact account address is typed.
- **REQ-MNU-13** Menus that depend on accounts (Go › Account, Mailbox › Sync Account, Empty Trash, Empty Spam, Dock error lines) rebuild within one second of an account being added, removed, reordered or changing health.
  Acceptance: Adding a fourth account makes Go › Account list it with ⌘4 within 1 s, without relaunch.
- **REQ-MNU-14** On Windows, a `≡` titlebar button and a press of `Alt` alone open the same menu tree, with the App menu folded in and every shortcut produced by 09's Windows mapping.
  Acceptance: On Windows 11, pressing `Alt` then `M` opens the Message menu, which shows Reply as Ctrl+R and Send as Ctrl+Enter, and View shows Show Sidebar as Ctrl+Shift+E; a test over the Windows menu tree finds every shortcut equal to 09's Windows column, no `Ctrl+Alt` or `Win+` shortcut and no use of `F10`.
- **REQ-MNU-15** Every menu command is reachable from the command palette (⌘K or Ctrl+K), which shows each command's current shortcut on the active platform. Density, Appearance and Reader, which the menu bar offers as choices, take the next choice when run from the palette, and the window says which.
  Acceptance: Typing "raw" in the palette lists "Raw Source ⌥⌘U" on macOS and "Raw Source Ctrl+U" on Windows.
- **REQ-MNU-16** Help › Keyboard Shortcuts (⌘/ or `?`) opens the Keyboard Shortcuts Overlay, listing every binding grouped as in REQ-KEY-14.
  Acceptance: Pressing `?` in the list opens the overlay, and its section headings match REQ-KEY-14's categories (Navigation, Triage, Classify, Compose, View, Search, Go to, Accounts, Attachments, Agents), with the focused context's section first.
- **REQ-MNU-17** Destructive menu items (Move to Trash above the bulk threshold, Mark All in View Done, Empty Trash, Empty Spam, Revoke Access) ask for confirmation, and every confirmation states the count or the account affected.
  Acceptance: Choosing Empty Trash › Deverge shows a dialog naming Deverge and the number of messages, and Cancel leaves Trash unchanged.
- **REQ-MNU-18** Menu titles and check marks track state: titles change with the state that drives them, and radio and check items show a check on the current value, without relaunch.
  Acceptance: After View › Reader › Below, reopening View › Reader shows the check on Below and not on Right; after pressing `S` on an unstarred thread, Edit shows "Undo Star" and Message shows "Unstar"; in CI the "✓ " title fallback is never used.
- **REQ-MNU-19** Single-key and chord bindings are never registered as NSMenuItem key equivalents; a menu item whose command has only a single-key binding draws that key as a hint, and the hint follows the live keymap.
  Acceptance: Rebinding Done from `E` to `D` in `keymap.json` makes Message › Done draw "D" within 1 s, and reading the item through the accessibility API shows an empty key equivalent.
- **REQ-MNU-20** Edit › Spelling (Show Spelling and Grammar and Check Document Now, both hidden until they work, REQ-MNU-08, and Check Spelling While Typing) runs through `fini-platform`'s spell-check trait, and the Edit menu contains no AppKit text-system submenu Fini does not implement.
  Acceptance: With the item checked, typing "teh" in a compose body draws a dotted underline under it and its context menu offers "the"; reading the Edit menu shows no Substitutions, Transformations, Speech, AutoFill, Start Dictation or Emoji & Symbols item.
- **REQ-MNU-21** Mark All in View Done excludes the Critical band unless the user ticks "Also mark the N Critical threads done" in its confirmation.
  Acceptance: In Inbox with 3 critical and 10 important threads, confirming with the box unticked clears the 10 and leaves the 3; ticking it clears all 13.
- **REQ-MNU-22** The Format menu holds Bold, Italic, Insert Link, Quote Level, Plain Text Only and Show HTML Preview, and the Message menu holds Send and Done, Choose From Address, Show Cc Field and Show Bcc Field, each with 09's shortcut and enabled only in compose.
  Acceptance: In a compose window, Format shows Bold ⌘B, Italic ⌘I, Insert Link ⇧⌘K, Plain Text Only ⇧⌘T and Show HTML Preview ⌥⌘P, and Message shows Send and Done ⇧⌘⏎, Choose From Address ⇧⌘M, Show Cc Field ⇧⌘C and Show Bcc Field ⇧⌘B; with the list focused, all of them are disabled.
- **REQ-MNU-23** Message › Reject Agent Draft with Reason… (`⇧⌫` in Agent Drafts) asks for an optional reason and reports the outcome `rejected` with that reason to the authoring agent.
  Acceptance: Selecting a draft by `bob` in Agent Drafts, pressing `⇧⌫` and entering "wrong tone" removes the draft from the queue, and `bob` receives a `draft_reviewed` event with outcome `rejected` and reason "wrong tone".
- **REQ-MNU-24** Copy on conversations (`⌘C` in the list, Edit › Copy, the palette) puts each one's subject, sender and Gmail web link on the clipboard, one line each, in the list's order with a blank line between conversations. The link opens the conversation in its own account; an account that is not Gmail has no link line. Text selected in the message being read is copied instead (REQ-RDR-37).
  Acceptance: Selecting two conversations and pressing `⌘C` gives two blocks of three lines (subject, `Name <address>`, `https://mail.google.com/mail/?authuser=…#all/…`) separated by one blank line; a subject holding a line break still takes one line.

## Cross-file dependencies

**For the 09 fixer.** 09's final table covers every key the menus show. These commands appear in menus with no key and are not in 09's table; 09 should register them as named commands (no keys needed) so REQ-KEY-01's palette test covers them:

| Command | Menu |
|---|---|
| `fini.go_to.screened_out` | Go › Screened Out. 03 lists Screened Out as a view; REQ-TRI-44's list does not include it, so no chord is required, but 09 may add one |
| `fini.view.reader_position`, `fini.view.density`, `fini.view.theme` | View (radio submenus) |
| `fini.compose.spellcheck_toggle`, `fini.compose.quote_increase`, `fini.compose.quote_decrease` | Edit › Spelling, Format › Quote Level |
| `fini.window.viewer` | Window › Message Viewer |
| `fini.forward_as_attachment`, `fini.redirect`, `fini.unsubscribe`, `fini.rule_from_message`, `fini.copy_sender` | Message, message row |
| `fini.about`, `fini.check_updates`, `fini.settings.accounts`, `fini.make_default_mail_app`, `fini.account.add`, `fini.sync_account`, `fini.toggle_offline`, `fini.mark_all_read`, `fini.done_all_in_view`, `fini.search.save`, `fini.search.edit_saved`, `fini.rules`, `fini.empty_trash`, `fini.empty_spam`, `fini.account.resync`, `fini.account.toggle_sync`, `fini.account.remove`, `fini.sync_status`, `fini.help`, `fini.help.mcp`, `fini.help.whats_new`, `fini.help.phone`, `fini.report_issue`, `fini.export_diagnostics` | App, File, Mailbox, Help |

**For other files.**

| File | What 11 needs |
|---|---|
| 14 | REQ-PLT-04's Acceptance expects rebinding Done to `D` to change the menu item's key equivalent to `D`. Under 11's rule single keys are never key equivalents; change it to assert the drawn hint changes and no key equivalent is registered (as REQ-MNU-19), or to use a ⌘ binding such as Reply → `⌥⌘R`. |
| 14 | The `fini-platform` spell-check trait (`NSSpellChecker`, `ISpellChecker`, the spelling panel), the menu check-state walk, and suppression of AppKit's Dictation and Emoji Edit items. |
| 02 | REQ-PRV-27 uses `G 1`–`G 9`; 09's "Changes other files must make" gives the exact edit to `Cmd-1`–`Cmd-9`. |

## References

- Apple HIG, The menu bar: https://developer.apple.com/design/human-interface-guidelines/the-menu-bar
- Apple HIG, Context menus: https://developer.apple.com/design/human-interface-guidelines/context-menus
- Apple HIG, Dock menus: https://developer.apple.com/design/human-interface-guidelines/dock-menus
- Apple, Mac keyboard shortcuts (system-reserved combinations): https://support.apple.com/en-us/102650
- Apple Mail keyboard shortcuts and menu order: https://support.apple.com/guide/mail/keyboard-shortcuts-mlhlb94f262b/mac
- Apple, `NSSpellChecker`: https://developer.apple.com/documentation/appkit/nsspellchecker
- Gmail keyboard shortcuts: https://support.google.com/mail/answer/6594
- Superhuman (single-key triage, ⌘K): https://superhuman.com
- Mimestream (menu structure in a native Gmail client): https://mimestream.com
- GPUI `set_menus` and `set_dock_menu` (Zed repository): https://github.com/zed-industries/zed/tree/main/crates/gpui
- Microsoft, Windows menus and context menus: https://learn.microsoft.com/en-us/windows/apps/design/controls/menus
- Microsoft, Keyboard accelerators and access keys: https://learn.microsoft.com/en-us/windows/apps/design/input/keyboard-accelerators
- Microsoft, `ISpellChecker`: https://learn.microsoft.com/en-us/windows/win32/api/spellcheck/nn-spellcheck-ispellchecker
