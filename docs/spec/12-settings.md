# 12 — Settings (SET)

Status: revised after review 1, 2026-12-10. Prefix `SET`. Related: `13-appearance.md` (APP), `11-menus.md` (MNU), `08-agents-mcp.md` (AGT, which owns the MCP client, scope and inbox-agent model), `02-accounts-providers.md` (PRV), `03-inbox-triage.md` (TRI, which owns every view and class name, D36), `04-reading-rendering.md` (RDR), `05-compose.md` (CMP), `06-attachments.md` (ATT), `14-platform-architecture.md` (PLT), `15-security-privacy.md` (SEC, which owns transport, consent and the store), `09-keyboard-commands.md` (KEY, which owns every key binding).

View and class names in this file are 03's: Inbox (the Critical band, then Important), Important, Other, Other › Notifications, Other › Marketing, Screener, Starred, Snoozed, Muted, Screened Out. Classes are Critical, Important, Notifications and Marketing. Design frames: `Settings — General` (L+D) and one frame per pane below.

## Context

Patrick said Superhuman had "good settings". In practice that means few settings, each with a sensible default, and nothing you must configure before the app is useful. Mimestream is the model for how a Gmail client's settings look on a Mac: a fixed-width window, a toolbar of panes with icons, and changes that apply instantly with no Save button.

Fini adds two things a developer wants:

- **A settings file.** Every control is backed by a key in `settings.json` (Allele's pattern), so settings can be versioned, diffed and edited by an agent or by hand.
- **Visibly safe defaults** for agents and privacy: MCP off, remote images blocked, client workspaces excluded from agents.

### The window

- Opened by `fini.settings` (`Cmd-,` in 09; Fini › Settings…). It is a single window: opening it again focuses the existing one.
- 900 pt fixed width, with the height fitted to the pane (D159; every settings frame is 900 pt). A toolbar row holds the pane icons with labels: ten, and eleven once the calendar ships with its Calendar pane between Signatures & Compose and Notifications (D180). The last pane is remembered.
- A search field at the top of the window (focused when Settings opens) filters controls across all panes and highlights matches, as macOS System Settings does.
- Changes apply immediately and are written to `~/Library/Application Support/Fini/settings.json` (Windows: `%APPDATA%\Fini\settings.json`).
- A **Restore Defaults** button at the bottom of each pane resets that pane only.
- The look follows the design frame settings-signatures-and-compose (D146). The title row has the pane name centred and the search at the right. Below it are icon tabs, then hairline rows with segmented, pop-up and switch controls. Restore Defaults is a quiet text button.
- The other panes follow their frames (D147). Radio choices are pop-ups, and long tables (views, per-account checklists, keywords) collapse to one line that opens them. The shortcut table spans the pane, and account details use the same rows and switches.
- Controls use the macOS settings form layout: right-aligned labels in a 220 pt column, controls on the left of the right column, and help text in `text.secondary` below the control.

### Control types

| Type | Meaning |
|---|---|
| Toggle | on/off switch (checkbox style on macOS 14+, switch for top-level enables) |
| Popup | single choice from a list |
| Segmented | 2–4 mutually exclusive options shown inline |
| Radio | single choice with a description per option |
| Stepper | integer with bounds |
| Slider | continuous value with tick marks |
| Text | single-line text field |
| Path | folder picker showing the current path |
| Table | editable list with + / − buttons |
| Swatches | colour choice from a fixed palette |
| Button | runs an action; destructive buttons are red and confirm |
| Info | read-only value |

A control that nothing in the shipped version acts on is greyed: faded, and neither the mouse nor the keyboard changes it (D191). Its row says "Not in this version yet"; Agents & MCP and Accounts say it once for the pane. The stored value is kept and applies when the control ships. A test (`set_03_every_control_is_read_or_greyed`) fails for a control that is neither read nor greyed, and for a greyed one that code reads.

Settings keys use dotted paths (`inbox.done_action`). Each table below lists the label, the type, the default, and the settings key.

## Panes

### 1. General

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Default mail app | Info + Button "Make Default" | Info shows the current handler | `mailto:` registration. Info is the app's name as the system gives it, or "Not set"; it is read again when Fini comes to the front. The Button is to its right and hidden when Fini is already the default. Fini never asks to be the default by itself |
| Open at login | Toggle | off | `general.open_at_login` (SMAppService on macOS, Run key on Windows) |
| Keep running when the last window closes | Toggle | on | `general.keep_running`; sync and MCP keep working; Dock icon stays (D25) |
| Show in menu bar | Toggle | on while Keep running is on; off and disabled otherwise | `general.menu_bar_extra`; the menu bar extra of REQ-PLT-09 (counts, agent activity, Pause agents, Open Fini, Quit) |
| Restore windows at launch | Toggle | on | `general.restore_windows` |
| Dock badge shows | Popup: Critical only / Critical + Important unread / All inbox unread / Nothing | Critical + Important unread | `general.badge` |
| Check for new mail | Popup: Every 30 s / 60 s / 2 min / 5 min / Manually | Every 30 s | `general.sync_interval_secs` = 30. Gmail `history.list` and Graph `delta` are polled at this interval **whether the window is shown, hidden or closed**; Fini never slows down when hidden, because that is when a Critical banner matters. Help text under 2 min, 5 min and Manually: "Critical notifications can be delayed by up to this interval." |
| Keep message bodies offline for | Popup: 30 days / 90 days / 1 year / All mail | 90 days | `general.body_cache_days` = 90 |
| Download attachments automatically up to | Popup: Never / 5 MB / 10 MB / 25 MB / Always | 10 MB | `general.attachment_autodownload_mb` = 10 |
| Attachment cache size | Popup: 1 GB / 2 GB / 5 GB / 10 GB / 20 GB / No limit | 5 GB | `general.attachment_cache_gb` = 5; least-recently-used eviction, pinned files never evicted (REQ-ATT-03) |
| Downloads folder | Path | `~/Downloads` | `general.downloads_dir` |
| Open links in | Popup: default browser / installed browsers | Default browser | `general.browser` |
| Check for updates automatically | Toggle | on | `general.auto_update` |
| Update channel | Segmented: Stable / Beta | Stable | `general.update_channel` |

### 2. Accounts

The left column is a Table of accounts (colour dot, name, address, status) in **account position** order. Dragging a row changes the position (`accounts[]` array order), which sets the sidebar order, the account switcher order, the `fini.account.n` shortcuts (`Cmd-1`…`Cmd-9` in 09), and the default From for a new message (position 1) (REQ-PRV-26, REQ-PRV-27). The **+** button opens the `Onboarding — Add Account` provider picker; the **−** button triggers Revoke Access and Remove. The right column edits the selected account.

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Description | Text | `Personal` for gmail.com, otherwise the domain's first part with a capital (`Deverge`). The account's name (D158), and the only one it has: every window, menu and notification shows it. While two accounts have the same name, each shows its address instead (D215). There is no limit to its length: a box cuts it to its width, a sentence, menu or title to 40 characters | `accounts[].name` |
| Colour | Swatches (the eight account colours in 13) | next unused colour in 13's order | `accounts[].color` |
| Ownership | Radio: Mine / I administer this Workspace / Client's Workspace | Mine for gmail.com, otherwise asked during onboarding | `accounts[].ownership`; Client's Workspace sets the agent and signature defaults below |
| Include in unified views | Toggle | on | `accounts[].unified` |
| Sync this account | Toggle | on | `accounts[].sync_enabled`. Not in this version yet: greyed, and an account stored as off still syncs, which its Status row says (D189) |
| Send-as addresses | Table | Gmail: loaded from `users.settings.sendAs`, read-only, with a Refresh button. JMAP: loaded from `Identity/get`, read-only. Graph and IMAP: the primary address only, editable with + / − (address and display name) | `accounts[].aliases[]` for hand-added aliases (REQ-PRV-25, REQ-CMP-16); a send refused for lack of send-as rights keeps the draft and shows the provider's error on it |
| Name | Text, one field per From address | the send-as display name from the provider; if that is empty, the name in the From header of the newest named message sent from the address (Gmail's `SENT` label, headers only, the newest 25); else empty | `accounts[].from_names[]` (`address`, `name`) once typed; the name recipients see (REQ-CMP-12, D183). A typed name is never overwritten; an emptied field sends the address alone |
| Screen first-time senders | Toggle | on when Ownership is Mine; off for I administer this Workspace and Client's Workspace (D35) | `inbox.screener_scope.<account id>`; the same value as the account's row in Inbox & Triage › Screener |
| Default From address | Popup | the primary address | `accounts[].default_from` |
| OAuth client | Popup of the stored BYO client configs, plus "Add Client…" | the client used at sign-in | `accounts[].oauth_client`; client secrets live only in the Keychain |
| Status | Info | Gmail: "Synced 09:14 · history ID 1234567 · 8,212 threads". Graph: "Synced 09:14 · delta links for 6 folders, oldest 2 min · 8,212 threads" | live |
| Re-authenticate… | Button | | runs the OAuth flow |
| Full Resync… | Button | | confirms; keeps local drafts |
| Revoke Access and Remove… | Button (destructive) | | revokes the token at the provider, deletes the Keychain entry and wipes local data; typed confirmation |

### 3. Inbox & Triage

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Views in the sidebar | Table of checkboxes, in 03's order (not reorderable, because 03 fixes the order): Inbox, Important, Other, Other › Notifications, Other › Marketing, Screener, Starred, Snoozed (when shipped), Muted, Screened Out. Inbox cannot be unticked | all on | `inbox.views`; 12 lists 03's views and defines none (D36) |
| View at launch | Popup (ticked views) | Inbox | `inbox.launch_view` = `inbox` (REQ-TRI-01) |
| Done does | Radio: "Archive (remove from Inbox)" / "Add the Fini/Done label, keep in Inbox" | Archive | `inbox.done_action` = `archive` (VISION decision, awaiting Patrick's confirmation; see `decisions.md`) |
| After Done, show | Popup: Next older thread / Next newer thread / Back to list | Next older thread | `inbox.after_done` |
| Undo history | Stepper 50–500 | 50 actions | `inbox.undo_depth`; the minimum is REQ-TRI-25's 50 |
| Undo toast stays for | Popup: 5 s / 8 s / 10 s | 5 s | `inbox.undo_toast_secs`; the minimum is REQ-TRI-26's five seconds |
| Mark as read | Popup: When opened / After 2 s in reader / Manually | When opened | `inbox.mark_read` |
| Conversation order | Segmented: Oldest first / Newest first | Oldest first | `inbox.thread_order` (Gmail order) |
| Bundle unimportant notifications | Toggle | on | `inbox.bundle_notifications` (class 3 grouped per sender into one row) |
| Screener | Table: one row per account with an on/off checkbox | on for accounts whose Ownership is Mine; off for I administer this Workspace and Client's Workspace (D35) | `inbox.screener_scope.<account id>`. Help text: "Mail that rules, packs or detectors recognise never waits in the Screener (03, REQ-TRI-35). On accounts with the Screener off, first-time senders go straight to Important or Other." |
| Classification | Radio: Rules only / Rules + connected agents | Rules + connected agents | `inbox.classifier`; with no agent connected this behaves as Rules only |
| Rules… | Button | | opens the Rules editor sheet: sender, domain, header, subject and keyword conditions mapped to a class or label |
| Possibly-critical keywords | Table | 03's list: `contract`, `agreement`, `invoice`, `overdue`, `final notice`, `signature` | `inbox.possibly_critical_keywords` (03's editable keyword scan, REQ-TRI-38) |
| Confirm bulk actions above | Stepper 10–500 | 25 threads | `inbox.bulk_confirm_threshold` |

### 4. Agents & MCP

Built from 08's model (clients made by a human, 08's nine scope names, per-client write budget and read limits, one global pause) and 15's transports (D30). 08 owns every limit and scope name; this pane mirrors its values exactly (D56). Nothing here can grant a send capability; there is no send scope (D32).

**Server and transports**

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Enable MCP server | Toggle (top-level switch) | **off** | `mcp.enabled` |
| Local socket and stdio | Info | "Unix socket `~/Library/Application Support/Fini/mcp.sock`, mode 0600 · stdio (launched by the client)" | 15's always-available local transports while the server is on |
| Loopback HTTP | Toggle | **off** | `mcp.http.enabled` (REQ-AGT-04, 15). Binds `127.0.0.1` only. Help text next to it: "Cloud-hosted agents such as ChatGPT cannot connect to Fini in v1. Run your agent locally over stdio or the socket." |
| HTTP port | Text (1024–65535) | empty until first enabled; Fini then picks a free port and keeps it | `mcp.http.port`; shown only while Loopback HTTP is on |

**Clients** (REQ-AGT-05, REQ-AGT-06)

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Clients | Table: name, scopes, accounts, write budget, last seen | empty | `mcp.clients[]`. A client exists only after a human creates it here. `inbox-agent` is listed, marked "built in", and cannot be removed |
| New Client… | Button, opens a sheet | | The sheet asks for a name, scopes and allowed accounts. **Create** shows the 256-bit token **once**, with copy-ready snippets for Claude Code and a generic stdio host (plus HTTP when Loopback HTTP is on). Only the token's hash is stored (15) |
| Scopes (per client) | Checkboxes: `read:meta`, `read:body`, `read:headers`, `read:raw`, `read:rules`, `write:labels`, `write:triage`, `write:drafts`, `write:summaries` | `read:meta`, `read:body`, `read:headers` | `mcp.clients[].scopes`; 08's names, so 15's `label` / `triage` / `draft` shorthand maps to `write:labels`, `write:triage` and `write:drafts` |
| Allowed accounts (per client) | Checkbox per account | on for Mine and administered accounts; **off** for client accounts | `mcp.clients[].accounts`. A client account can be ticked only if its consent record allows agent access (15, D4) |
| Regenerate token… | Button (per client) | | Reopening a client never shows its old token; this is the only token action. Confirms, then shows the new token once and invalidates the old one |
| Write budget (per client) | Two steppers: write calls per minute 1–600; message changes per hour 10–6000 | 60 write calls per minute (15 REQ-SEC-22); 600 message changes per hour (REQ-AGT-17) | `mcp.clients[].budget_per_min`, `mcp.clients[].budget_per_hour`. Hitting either pauses that client's writes (`-32011` `rate_limited`) until a human resumes it here; its reads continue |
| Read limits (per client) | Two steppers: read calls per minute 10–1200; message bodies per hour 100–20000 | 120 read calls per minute; 2,000 message bodies per hour (REQ-AGT-17, 15 REQ-SEC-33) | `mcp.clients[].read_calls_per_min`, `mcp.clients[].bodies_per_hour`. A read over either returns `-32012` `read_rate_limited` and is audited; writes are unaffected |
| Max messages per tool call | Stepper 1–100 | 50 | `mcp.max_batch` (D56); 100 is 08's hard ceiling for write calls (REQ-AGT-14), so no value above 100 can be set |
| Remove client… | Button (per client, destructive) | | revokes the token; audit entries stay |

**Global controls**

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Pause agents | Toggle | off | `mcp.paused`; 08's single global pause (REQ-AGT-35, D80), the same state as the App and Dock menus, the menu bar extra and the `agents.toggle_pause` command. While on, every write tool from every client and `inbox-agent` returns `agents_paused` and changes nothing; reads, resources, subscriptions and events keep working; the inbox agent makes no model requests. Survives a restart |
| Process new mail as it arrives | Toggle | off | `mcp.background_processing`; notifies subscribed clients of new messages |
| Agent label prefix | Info | `ai/` | labels written by agents always carry this prefix |
| Show Agent Drafts in the sidebar | Toggle | on | `mcp.drafts_view` |
| Keep audit log for | Popup: 30 days / 90 days / 1 year / Forever | 90 days | `mcp.audit_retention_days` |
| Open Audit Log | Button | | Window › Agent Activity |
| Revert agent changes… | Button | | 08's bulk revert (REQ-AGT-16): choose a client and a time range; confirms with a count and lists conflicts |

**Inbox agent** (REQ-AGT-27 to REQ-AGT-31, D27)

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Enable inbox agent | Toggle | **off** | `agent.enabled` |
| Endpoint | Popup: Ollama (`http://localhost:11434/v1`) / LM Studio (`http://localhost:1234/v1`) / llama.cpp server (`http://localhost:8080/v1`) / Custom URL… / Cloud: OpenAI-compatible… / Cloud: Anthropic | Ollama | `agent.endpoint` (`ollama`, `lmstudio`, `llamacpp`, `custom`, `cloud_openai`, `cloud_anthropic`); Custom shows a URL field, `agent.endpoint_url` |
| Model | Popup, filled from the endpoint's model list; free text for cloud endpoints | empty (the first model the endpoint lists once Test connection succeeds) | `agent.model` |
| Test connection | Button | | reports the model name and round-trip time, or the error ("Connection refused at localhost:11434"); rules-only classification continues on failure |
| API key | Secure text | empty; shown only for cloud endpoints | stored as 15 specifies (REQ-SEC-01), never in `settings.json` |
| Accounts sent to this endpoint | Checkbox per account | local endpoints: every account the inbox agent may read; cloud endpoints: **none ticked** | `agent.cloud_accounts`. For a cloud endpoint each account is ticked one by one (D27), and ticking one shows a confirmation naming the provider ("Mail from Deverge will be sent to Anthropic"). A client account can be ticked only if its consent record lists this endpoint (REQ-AGT-30, REQ-SEC-26) |
| Inbox-agent scopes | Checkboxes (08's nine) | `read:meta`, `read:body`, `write:labels`, `write:summaries` | `mcp.clients[inbox-agent].scopes` (REQ-AGT-28) |
| Confidence needed to classify | Slider 0.5–0.95 | 0.8 | `agent.confidence_threshold` (REQ-AGT-26); below it the message stays Important |
| Pause on Low Power Mode or battery below 20 % | Toggle | on | `agent.pause_on_low_power` (REQ-AGT-31); queued work drains in arrival order when conditions clear |

### 5. Keyboard

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Shortcut preset | Popup: Fini / Superhuman | Fini | `keyboard.preset` = `fini` \| `superhuman` (09's key name and its two presets, D20) |
| Single-key shortcuts | Toggle | on | `keyboard.single_keys`; off leaves only ⌘ shortcuts |
| Chord timeout (`G` then `I`) | Slider 1000–2500 ms, 100 ms steps | 1500 ms | `keyboard.chord_timeout_ms` (09's 1,500 ms chord window for `G` and `Shift-C`; 09 D6 rejects 1000 ms as the default, and the range keeps 1000 ms as the shortest choice) |
| Show shortcut bar | Toggle | on | `view.footer` (mirrors View › Show Shortcut Bar, command `fini.view.shortcut_bar`, key per 09) |
| Show shortcuts in tooltips | Toggle | on | `keyboard.tooltips` |
| Shortcuts | Table with search: command, binding, conflict marker; click a binding to record a new one | the preset's map | saved to `keymap.json` as overrides only |
| Conflicts | Info row per conflict | none | warns on duplicates and macOS-reserved combinations (KEY list) |
| Global shortcut for New Message | Recorder | none | `keyboard.global_compose`; works when Fini is in the background |
| Open keymap.json | Button | | opens it in the external editor |
| Restore Preset Shortcuts | Button | | clears the overrides |

### 6. Appearance

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Theme | Segmented: System / Light / Dark | System | `appearance.theme` |
| Accent colour | Swatches: Fini Blue, Indigo, Purple, Pink, Teal, Green, Sky, Graphite (13's eight sets) + "Follow system" | Fini Blue | `appearance.accent` |
| Density | Segmented: Compact / Comfortable / Roomy | Comfortable | `appearance.density` |
| Text size | Slider 11–18 pt | 13 pt | `appearance.font_size`; scales type and row heights together (13) |
| Reader font | Popup: System / Serif (New York) | System | `appearance.reader_font` |
| Show account colour on rows | Toggle | on | `appearance.row_account_marker` (only shown with 2+ accounts) |
| HTML mail in dark mode | Radio: Adapt colours / Original on a light card / Always original | Adapt colours | `appearance.dark_html` (APP) |
| Reader width | Popup: Readable (720 pt) / Full | Readable | `appearance.reader_width` |

### 7. Signatures & Compose

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Compose format | Segmented: Markdown / Plain text | Markdown | `compose.format` (VISION: Markdown converted to HTML) |
| Signatures | Table: one row per From address, grouped by account, each drawn as sent (logo included) with an Edit that opens a WYSIWYG editor with Gmail's toolbar, images and Cancel/Save (D175) | Each Gmail alias seeded once from its `users.settings.sendAs` signature, HTML kept; other addresses empty | `compose.signatures[]` (`account`, `address`, `html`, sanitised); images as files in `signature-images/` beside `settings.json`, a remote one downloaded once and kept there (D183); seeding never overwrites a row, and Fini never writes to Gmail |
| Signature position in replies | Segmented: Above quoted text / Below quoted text | Above quoted text | `compose.signature_position` |
| Undo send delay | Popup: Off / 5 s / 10 s / 20 s / 30 s | 10 s | `compose.undo_send_secs` = 10 |
| Default reply | Segmented: Reply / Reply All | Reply | `compose.default_reply` |
| Reply from | Popup: Address the message was sent to / Account's default From | Address the message was sent to | `compose.reply_from` |
| Quote in replies | Popup: Whole message / Selected text when there is a selection | Selected text when there is a selection | `compose.quote` |
| Include attachments when forwarding | Toggle | on | `compose.forward_attachments` |
| Mark thread Done after sending a reply | Toggle | off | `compose.send_and_done` |
| Check spelling while typing | Toggle | on | `compose.spellcheck` |
| Warn about a missing attachment | Toggle | on | `compose.warn_missing_attachment` (detects "attached", "enclosed" and similar with no file) |
| Warn before sending outside the client's domain | Toggle | on | `compose.warn_external_client`; only for Client's Workspace accounts |
| Suggest a link instead of attaching files above | Popup: 10 MB / 25 MB / Never | 25 MB | `compose.large_file_mb` (Gmail's limit is 25 MB) |

### 7a. Calendar

Added with the calendar stages (D178 to D180), between Signatures & Compose and Notifications. Frame: settings-calendar (L+D).

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Show Calendar in the sidebar | Toggle | on | `calendar.show_in_sidebar`. Off, the CALENDAR section is not there and an open Calendar view goes back to the Inbox; reminders and invites carry on (REQ-WIN-27) |
| Week starts on | Popup: Monday / Sunday / Saturday | Monday (from macOS) | `calendar.week_start`; the first day in Week and Month (REQ-WIN-34, REQ-WIN-35) |
| Show events you declined | Toggle | off | `calendar.show_declined`; on, they are in the Calendar view, marked Declined |
| Time zone | Info | the Mac's zone | events are shown in it; the original zone appears in the detail when it differs |
| Accounts | One row per Google account: colour dot, "primary calendar" (its shared and subscribed calendars come with it, D182), state (Connected, or Asks Google when turned on), Toggle | on for accounts already granted, off otherwise | `calendar.accounts[]`; turning one on asks for the calendar scopes after the explanation sheet, unless an invite answer already did (D179, D182). Turned off, Fini deletes what it read of that calendar (REQ-SET-28) |
| Calendar permission | Popup: Remove for an account… | none | lists the accounts that have it. Fini stops using the calendar at once and turns it off, then signs that account in again in the browser for mail alone (REQ-PRV-31) |
| New invite | Popup: Banner with Yes, Maybe, No / Banner / Badge only / None | Banner with Yes, Maybe, No | `calendar.notify.new_invite` (D180). An invite's banner replaces the new-mail banner of the message that carries it; None posts none. Badge only posts none either, and counts the unread invite on the Dock even when its class is not one *Dock badge shows* counts (Nothing still shows nothing). An invite whose sender waits in the Screener or is blocked, or whose thread is muted, posts no banner and adds no badge; its card shows when the mail is opened (D185). An invite on an account whose calendar is off is ordinary mail |
| Updated or cancelled invite | Popup: Banner / Badge only / None | Banner | `calendar.notify.changed_invite`; a cancellation, or an invite for an event Fini has already seen one for |
| Remind me before meetings | Toggle | on | `calendar.reminders.enabled` |
| How long before | Popup: 5, 10, 15, 20, 30 minutes, 1 hour | 15 minutes | `calendar.reminders.lead_minutes` (D180, D182) |
| Also remind when it starts | Toggle | on | `calendar.reminders.at_start` |
| Remind for | Popup: Events I accepted or haven't answered / Only events I accepted | Events I accepted or haven't answered | `calendar.reminders.scope`; declined and all-day events never remind. Only calendars the user owns remind: a shared or subscribed calendar holds other people's meetings |
| Sound | Popup: Glass / None | Glass | `calendar.reminders.sound`; the macOS alert sound of that name; None is silent |

### 8. Notifications

Invite and meeting-reminder notifications are set in the Calendar pane (D180); this pane's Allow notifications row covers them too.

One row per class in 03's vocabulary, so every message matches exactly one class row. Defaults follow D37.

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Allow notifications | Info (OS permission state: Allowed / Denied / Not asked) + "Open System Settings" Button | Not asked until the first account is added | `notify.enabled` = true. **When the prompt appears:** once, right after the first account finishes connecting, because Critical banners are on by default. A short sheet explains "Fini notifies you of Critical mail" and then triggers the OS prompt. It is never shown at first launch with no accounts |
| Critical | Popup: Banner + sound / Banner / Badge only / None | Banner + sound | `notify.critical`; marked Time Sensitive when the entitlement is present |
| Important | Popup: same options | Banner | `notify.important` (D37) |
| Notifications | Popup: same options | None | `notify.notifications` |
| Marketing | Popup: same options | None | `notify.marketing` |
| New sender waiting in Screener | Popup: same options | Badge only | `notify.screener` |
| Possibly critical in the Screener | Toggle | on | `notify.possibly_critical_screener` (03) |
| Agent draft ready for review | Toggle | on | `notify.agent_draft` |
| Account needs attention (auth or sync error) | Toggle | on (cannot be set to None for auth expiry) | `notify.account_health` |
| Show message preview | Popup: Always / Never | Always | `notify.preview`. Never: every notification that would show mail says "New mail" and the account, also for Critical mail, and still opens its thread. Hiding it only while the Mac is locked is macOS's own setting, which the row names (D189) |
| Sound | Popup (system sounds) | "Glass" for Critical; none for the others | `notify.sound` |
| Per-account | Table of toggles per account | on for all | `notify.accounts` |
| Quiet hours | Toggle + time range | off; 22:00–07:00 when enabled | `notify.quiet_hours`, on the Mac's own clock and time zone; Critical mail still notifies and meeting reminders still come; everything else, invite banners too, is silent and is not posted later |

### 9. Privacy & Security

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Remote content in messages | Radio: Ask / Always / Never | Ask | `privacy.remote_content` (`ask`, `always`, `never`; D167). Ask: blocked, with 04's banner. Always: every non-tracker remote image loads, no banner. Never: blocked, and no Load choice. Trackers are blocked under all three. The values `block` and `load` of 0.1.14 and earlier read as `ask` and `always` |
| Also load for people I have written to | Toggle per account | off | `accounts[].remote_content_sent_to`; 04's per-account allow. "People I have written to" means addresses in that account's Sent mail; Fini has no contacts source and requests no contacts scope |
| Remote content exceptions | Table: type (Sender / Domain), value, account, date added, remove button (−) | empty | `privacy.remote_content_exceptions[]`; filled by the reader banner's "Always from this sender / domain" (REQ-RDR-11), and each row is revocable here (REQ-SEC-09) |
| Block tracking pixels | Toggle | on, locked on in every mode (D167) | `privacy.block_trackers`; shown so the user can see trackers are blocked, never switchable |
| Show authentication warnings (SPF, DKIM, DMARC failures) | Toggle | on | `privacy.auth_warnings` |
| Warn about lookalike sender domains | Toggle | on | `privacy.lookalike_warnings` |
| Show the real address when link text differs | Toggle | on | `privacy.link_reveal` |
| Confirm before opening mismatched links | Toggle | on | `privacy.link_confirm` |
| Ask when a message requests a read receipt | Toggle | off | `privacy.read_receipt_prompt` (REQ-SEC-11). Off: the request is ignored. On: an inline prompt offers to send one. Fini never sends a receipt automatically |
| Encrypt local mail cache | Info | "On: key stored in Keychain" | always on (SEC); shown for assurance, not configurable |
| Lock Fini after inactivity | Popup: Never / 5 min / 15 min / 1 hour | Never | `privacy.lock_after`. Greyed: not in this version yet (D189) |
| Unlock with Touch ID | Toggle | off; enabled when Lock is set | `privacy.touch_id`. Greyed: not in this version yet (D189) |
| Send crash reports | Toggle | **off** | `privacy.crash_reports` = false (REQ-SEC-27: opt-in); reports never include subjects, addresses, bodies or tokens |
| Usage analytics | Info | "Fini collects no usage analytics." | no setting, because nothing is collected |
| Clear local cache… | Button | | deletes cached bodies and attachments; accounts stay signed in |
| Export my data… | Button | | settings, rules, keymap, audit log and agent drafts as a zip |

### 10. Advanced

| Control | Type | Default | Key / notes |
|---|---|---|---|
| Data folder | Path (Info + "Show in Finder") | `~/Library/Application Support/Fini` | moving it requires a relaunch |
| Settings file | Info + "Open in Editor" Button | `settings.json` path | edits are picked up live |
| Log level | Popup: Error / Warning / Info / Debug | Info | `advanced.log_level`; Debug auto-reverts after 24 h |
| Open Logs Folder | Button | | |
| Concurrent sync requests per account | Stepper 1–8 | 4 | `advanced.sync_concurrency` |
| Sync page size | Popup: 100 / 250 / 500 | 500 | `advanced.sync_page_size`; Gmail `history.list` `maxResults`, Graph `delta` `Prefer: odata.maxpagesize` |
| Provider limits | Info, per account | live | Gmail: quota units used today. Graph: throttled responses (HTTP 429) in the last 24 h and the last `Retry-After` value |
| HTML rendering engine | Popup | the engine chosen by the RDR spike | `advanced.renderer`; the non-default option is labelled "Experimental" |
| Network proxy | Popup: Use system settings / None | Use system settings | `advanced.proxy` |
| MCP traffic inspector | Toggle | off | `advanced.mcp_inspector`; shows raw JSON-RPC in Agent Activity |
| Full Resync All Accounts… | Button | | confirms |
| Export Diagnostics… | Button | | same as Help › Export Diagnostics |
| Reset All Settings… | Button (destructive) | | resets `settings.json` and `keymap.json`; accounts are untouched |

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Settings window shape | Fixed-width toolbar panes (Mimestream, Apple Mail) | A sidebar list like macOS 13+ System Settings (heavy for ten panes; Mimestream uses toolbar panes); in-app settings inside the main window (Superhuman's web model; non-native) |
| Apply model | Instant apply, no Save button | OK/Cancel (not a Mac convention for settings) |
| Storage | `settings.json`, readable and watched for edits | Opaque `NSUserDefaults` plist (not diffable, awkward for agents to read, and different on Windows) |
| MCP default | Off, read-only scope once on | On by default (an agent surface must be an explicit choice); write scopes on by default (violates least privilege) |
| Remote images | Blocked by default | Load by default (tracking pixels; Apple Mail's Privacy Protection proxies images, but Fini has no server to proxy through) |
| Signatures | Fini owns each alias's signature, seeded once from Gmail (D174), stored as sanitised HTML and edited WYSIWYG (D175) | Gmail's signature as the live source (Patrick's 0.1.17 dogfood: he sets his signature in Fini, as other clients do); writing back to Gmail (a wider OAuth scope); Markdown-only signatures (no logo, D175) |
| Undo send | 10 s | 5 s (too short to catch a mistake); 30 s (delays every send) |
| Number of settings | Only what a person would plausibly change; everything else is hard-coded | Exposing every knob (against *calm*, and every combination multiplies testing) |
| Screener scope | Per account, on for Ownership = Mine (D35) | "Personal accounts / All accounts" (undefined against the Ownership values, and D53 conflicted with D2) |
| Background polling | The chosen interval applies when hidden too | 5 min when hidden (a Critical banner could arrive five minutes late) |
| Notification permission prompt | After the first account is added (D93) | At first launch (asks before there is anything to notify about); only when the user turns notifications on (Critical banners are on by default, so they would never appear) |
| MCP clients | Created by a human, token shown once (08) | Approve on connect (a connect-time prompt is easy to click through, and gives no token to revoke) |
| Crash reports | Off by default | Ask (a dialog after a crash invites a reflex yes) |
| Snippet lines | Fixed by density (13) | A separate control (breaks the fixed row heights 13 needs) |

## Limitations and how they are overcome

- **GPUI has no native form controls**, so Fini's settings controls are drawn, not AppKit widgets. Overcome: Fini builds one shared settings-form component (label column, control, help text) from APP tokens, and the Settings — General frame is checked side by side with Mimestream's General pane in design review.
- **Gmail signatures are HTML.** A Markdown composer can't edit them directly. Overcome: Gmail signatures are inserted as-is (HTML) and are read-only in Fini. Editing happens in Gmail, and the Refresh button re-fetches. Fini signatures are Markdown.
- **Fini runs hidden or with no window for hours.** Polling at a slower rate when hidden would delay Critical banners. Overcome: the interval does not change when hidden, and an App Nap activity assertion (REQ-AGT-32) keeps the poll timer on schedule.
- **The OS can deny notification permission**, which makes the toggles meaningless. Overcome: the pane shows the live permission state and an "Open System Settings" button, and the Critical class falls back to a Dock badge and a red toolbar chip, which need no permission.
- **Time Sensitive notifications need an entitlement** that may be denied for a developer-ID build. Overcome: without it, Critical uses a standard banner with sound, and the pane says so.
- **Hand-edited `settings.json` can be invalid.** Overcome: an invalid file shows a banner naming the line and error, the last valid settings stay in effect, and the file is set aside before the next change is written (decisions.md D257). Unknown keys are preserved but ignored.
- **Touch ID is unavailable on Windows.** Overcome: Windows Hello is used through the same setting, and the label adapts to the platform.

## Requirements

- **REQ-SET-01** Settings opens with ⌘, as a single 900 pt fixed-width window with ten toolbar panes in this order: General, Accounts, Inbox & Triage, Agents & MCP, Keyboard, Appearance, Signatures & Compose, Notifications, Privacy & Security, Advanced; from the calendar stages (D180) an eleventh, Calendar, sits between Signatures & Compose and Notifications.
  Acceptance: Pressing ⌘, twice shows one Settings window whose toolbar lists those ten panes in that order, and in a calendar build the eleven panes with Calendar eighth.
- **REQ-SET-02** Every control applies immediately with no Save button and persists to `settings.json` under the key listed in this file. A text field is saved by Enter, by a click outside it, when another pane opens, and when Settings closes or Fini quits. Escape drops what was typed, and a field that was not changed saves nothing. A new alias or keyword is added with Enter only (decisions.md D269).
  Acceptance: Changing Density to Compact updates open windows within one frame, and `settings.json` contains `"appearance": {"density": "compact"}` within 1 s. A description typed for an account is in `settings.json` after a click on another control, which does its own work too, and after ⌘W; after Escape it is not.
- **REQ-SET-03** On first launch, every control shows the default value listed in this file.
  Acceptance: With no `settings.json`, a snapshot test of all ten panes matches the defaults table values (for example undo send 10 s, MCP off, remote content Block).
- **REQ-SET-04** Editing `settings.json` while Fini runs applies valid changes live; an invalid file shows a banner with the line number and keeps the last valid settings. At a start, what can be read of a damaged file counts, and the defaults for the rest; an account or a signature counts whole or not at all. A damaged file is set aside as `settings.unreadable-1.json` before Fini writes a new one, and a file that cannot be opened is never written over. Fini says both in the banner, with *Show in Finder* (decisions.md D257). An account that is missing for that reason is not one that was removed: its mail and its sign-in stay (decisions.md D257). When a changed file has an account that is not connected yet, it connects at once, unless it is being removed (decisions.md D261).
  Acceptance: Writing `"theme": "dark"` flips the theme within 1 s; writing a trailing comma shows "settings.json line 12: …" and the theme stays dark. With one of three accounts damaged in the file, the next start has the other two and every other setting; the first change then leaves the old file, byte for byte, beside the new one.
- **REQ-SET-05** The Settings search field filters controls across all panes and highlights each match.
  Acceptance: Typing "undo" shows matches in Inbox & Triage (Undo history, Undo toast stays for) and in Signatures & Compose (Undo send delay), each highlighted.
- **REQ-SET-06** Each pane's Restore Defaults resets only that pane's controls.
  Acceptance: Changing Density and Undo send delay, then choosing Restore Defaults in Appearance, resets Density to Comfortable and leaves Undo send at its changed value.
- **REQ-SET-07** The Accounts pane edits each account's position, description, colour, ownership, unified inclusion, sync, Screener, default From and OAuth client, lists send-as addresses read from Gmail or JMAP, has an editable Name for each From address (D183), and lets the user add aliases by hand on Graph and IMAP accounts.
  Acceptance: For an account with two Gmail aliases, the Send-as table lists both; changing the colour to Orchid updates its sidebar marker immediately; on an IMAP account, adding an alias makes it selectable in From. A Gmail address whose sendAs entry has no display name shows the name it was last sent under; typing another name changes the From of the next message, and a later refresh leaves it as typed. Two accounts described "Personal" both show their address in the sidebar, the filter token and notifications; describing one of them "Work" brings both names back. A settings file with a short label from before D215 loads, and a search saved with `account:<that label>` finds the same account.
- **REQ-SET-08** Setting an account's ownership to Client's Workspace turns off that account's agent visibility and enables external-domain send warnings by default.
  Acceptance: After choosing Client's Workspace for Acme, Agents & MCP shows Acme unchecked, and an MCP `list_accounts()` call omits Acme.
- **REQ-SET-09** Inbox & Triage exposes the Done action choice, defaulting to Archive (remove `INBOX`), and the choice changes the Gmail label operation that `E` performs.
  Acceptance: With the default, `E` removes `INBOX` from the thread in Gmail; after switching to the label option, `E` adds `Fini/Done` and leaves `INBOX` present.
- **REQ-SET-10** The MCP server is off on first launch; a client exists only after a human creates it in Agents & MCP, receives 08's default scopes (`read:meta`, `read:body`, `read:headers`), and sees its token exactly once; no scope that permits sending exists in the UI or the settings schema.
  Acceptance: On a fresh install the MCP socket file does not exist. After enabling and creating client `bob` with defaults, the sheet shows the token once; closing and reopening `bob` shows no token and offers only "Regenerate token…"; `bob` calling `set_labels` gets `scope write:labels not granted`; the settings JSON schema has no `send` scope value.
- **REQ-SET-11** Pause agents is 08's global pause (REQ-AGT-35): while on, every write tool returns `agents_paused` and changes nothing, reads and events continue, the inbox agent makes no model requests, the state survives a restart, and the same state shows in the App and Dock menus and the menu bar extra.
  Acceptance: With Pause agents on, `mark_done` from `bob` returns `-32010` `agents_paused` and the thread keeps `INBOX`, while `get_thread` from `bob` succeeds and `events_since` returns an `agents_paused` event; the App menu reads "Resume Agents"; after relaunch the toggle is still on.
- **REQ-SET-12** Keyboard settings let the person record a new binding for any command, flag duplicates and macOS-reserved combinations, and save only overrides to `keymap.json`.
  Acceptance: Recording ⌘Space for Star shows a conflict marker naming Spotlight, and `keymap.json` contains only the one changed binding.
- **REQ-SET-13** Signatures & Compose lists one editable signature per account and From address (D174), stored as sanitised HTML (D175). A Gmail alias's row is seeded from its sendAs signature, HTML and logo kept, the first time the alias is fetched; after that the row is Fini's and later fetches leave it alone. Rows saved by 0.1.17 or by D174's Markdown migrate to HTML once. A row's remote images are downloaded once and kept as files, when it is seeded, at launch for rows saved earlier, and on Save (D183). Each signature keeps its own unsaved text, in memory, until it is saved or cancelled or Fini ends (D258): Edit on another one and closing Settings leave it there. Edit shows it again, and so does Settings when it opens, for the one that was open.
  Acceptance: After the first sync a Gmail alias's row shows its Gmail signature, logo included; editing the row in Settings saves sanitised HTML to `settings.json`, with any pasted image as a file under `signature-images/`, and a new compose from that alias shows the edit; a later sync that carries a changed Gmail signature leaves the row as edited. A row with an `https:` logo has a `fini-sig:` one after the next launch, from a single request; if the download fails, is over 1 MB or is not a PNG, JPEG, GIF or WebP, the URL stays.
- **REQ-SET-14** The undo-send delay defaults to 10 s and offers Off, 5, 10, 20 and 30 s.
  Acceptance: With the default, after Send the "Undo" toast stays for 10 s, and the message is absent from Gmail Sent until the delay ends.
- **REQ-SET-15** Notifications are set with exactly one row per 03 class: Critical defaults to Banner + sound, Important to Banner, Notifications and Marketing to None (D37), and Critical still notifies during quiet hours.
  Acceptance: Under the defaults, an Important fixture posts a banner without sound and a Marketing fixture posts nothing; during quiet hours a Critical fixture posts a banner with sound and a Notifications fixture posts nothing; the pane has no "Other mail" or "Feed" row.
- **REQ-SET-16** Remote content is blocked by default (Ask), and tracking pixels are blocked in every remote-content mode.
  Acceptance: Opening a newsletter with a 1 × 1 tracking image on a fresh install makes no network request to the image host (verified with a proxy log).
- **REQ-SET-17** Privacy & Security states that Fini collects no usage analytics, Send crash reports defaults to off, and a report never includes mail content or addresses.
  Acceptance: On a fresh install the toggle reads off and a forced crash sends no report (network log); with the toggle on, a forced crash produces a report whose payload contains no `@` characters and no subject strings from the cache.
- **REQ-SET-18** Advanced shows the data folder, settings file, log level, sync concurrency, sync page size, per-account provider limits (Gmail quota, Graph throttling) and renderer choice, and Debug logging reverts to Info after 24 hours.
  Acceptance: Setting Log level to Debug, then advancing the clock 24 h, shows Info in the pane and in `settings.json`.

- **REQ-SET-19** The Screener is set per account and defaults to on only for accounts whose Ownership is Mine (D35); recognised machine mail bypasses it on every account.
  Acceptance: Under the defaults, a plain message from a never-seen sender to a "Client's Workspace" account lands in Important or Other and not in the Screener; the same message to a "Mine" account lands in the Screener; a GitHub `review_requested` message from a never-seen sender to the Mine account lands in Important.
- **REQ-SET-20** Agents & MCP has an Inbox agent section with enable (off), endpoint preset, model, Test connection, an API key for cloud endpoints stored outside `settings.json`, per-account ticks for a cloud endpoint (none ticked by default, confirmation naming the provider, client accounts only with recorded consent), the inbox agent's scopes, the confidence threshold and the low-power pause.
  Acceptance: With a cloud key set and only the personal account ticked, a message arriving in the Deverge account produces no request to the cloud host (proxy log); ticking Deverge shows a confirmation naming the provider; `settings.json` contains no API key.
- **REQ-SET-21** Mail polling runs at the chosen interval whether Fini's window is shown, hidden or closed, and the notification permission prompt appears once, after the first account is added, not at first launch.
  Acceptance: With default settings and Fini hidden, a Critical fixture delivered to Gmail posts its banner within 60 s; on a fresh install no prompt appears before an account is added, and the prompt appears once after the first account connects.
- **REQ-SET-22** Privacy & Security lists every remote-content exception (sender or domain, with its account) with a remove button, offers the per-account "Also load for people I have written to" toggle (off), and has a read-receipt prompt toggle that is off by default. Choosing "Always from this sender" or "from this domain" in a message's banner adds a row here, so the choice survives a restart (D167).
  Acceptance: Choosing "Always from this domain" in the reader adds a Domain row; removing it blocks images again on the next open; opening a message with `Disposition-Notification-To` under the defaults shows no prompt and sends nothing.
- **REQ-SET-23** General has a menu bar extra toggle (on while Keep running is on) and an attachment cache size (default 5 GB).
  Acceptance: On a fresh install the menu bar shows the Fini status item and the cache popup reads 5 GB; turning Keep running off removes the status item and disables its toggle.
- **REQ-SET-25** Agents & MCP shows 08's limits with 08's defaults: per client, write budget 60 write calls a minute and 600 message changes an hour, read limits 120 read calls a minute and 2,000 message bodies an hour; and Max messages per tool call 1–100, default 50; scope checkboxes use exactly 08's nine `read:*` / `write:*` names.
  Acceptance: On a fresh install a new client shows 60, 600, 120 and 2,000, and Max messages per tool call shows 50 and cannot be set above 100; with defaults, `bob`'s 121st `get_thread` in one minute returns `-32012` `read_rate_limited` while a `mark_done` in the same minute succeeds, and its 601st message change in an hour pauses its writes with `-32011`; the scope checkboxes read `read:meta`, `read:body`, `read:headers`, `read:raw`, `read:rules`, `write:labels`, `write:triage`, `write:drafts`, `write:summaries`.
- **REQ-SET-26** *Remote content in messages* offers Ask (default), Always and Never, and the choice persists. Always loads every remote image that is not a tracker, from every sender, with no remote-content banner; Never blocks remote content and offers no Load choice; trackers stay blocked in all three (D167).
  Acceptance: Choosing Always writes `"remote_content": "always"` to `settings.json`, and a fresh load reads it back. Under Always a fixture from an unknown sender with one normal image and one 1 × 1 pixel requests only the normal image, shows no remote-content banner and shows "1 tracker blocked". Under Never a fixture from an allow-listed sender makes no request and its banner offers no Load choice.
- **REQ-SET-27** (Milestone: calendar stages, D180.) The Calendar pane shows the controls and defaults in its table, as frame settings-calendar draws them; an account's calendar toggle that is turned on without the calendar grant (REQ-PRV-31) opens the explanation sheet before Google's consent, and a declined consent leaves the toggle off.
  Acceptance: With no `settings.json`, the Calendar pane shows Show Calendar on, Monday, declined events off, New invite "Banner with Yes, Maybe, No", reminders on at 15 minutes with the start-time reminder on; turning on an ungranted account shows the explanation sheet, and cancelling Google's consent leaves the toggle off and the scope ungranted.
- **REQ-SET-28** (Milestone: calendar stages, D180.) For every timed event on a calendar the user owns, on an enabled account, that the user accepted or has not answered, Fini posts a Mac notification at the chosen lead time (5, 10, 15, 20, 30 minutes or 1 hour; default 15) with Join when the event has a meeting link and Snooze 5 min, and a second at the start time when that option is on; declined and all-day events post none; each new invite posts one banner with Yes, Maybe, No and Open in Fini, whose answers follow REQ-ATT-23 and are never triggered by an agent; an invite whose sender waits in the Screener or is blocked, or whose thread is muted, posts none (D185). Settings › Notifications turned off, or an account's own switch there, silences its invites and its meeting reminders (D198), and Settings › Calendar says so beside MEETING REMINDERS. In quiet hours an invite posts no banner of its own (its mail notifies if it is Critical) and a meeting reminder still comes. With *Show message preview* off, an invite's banner says "New invite" and the account, a reminder "Meeting in 15 min" and the account, both with their buttons, and nothing of the event. An answer from a banner that is not sent, for whatever reason but the user closing the explanation sheet, posts a notification that says so and opens the message. When Google says the calendar permission is gone, Settings › Calendar stops showing the account as connected, the banner says so once, and nothing more is read, and the events already read still remind; a network or server error changes neither. When the user turns an account's calendar off or removes its permission, Fini deletes the events it had read, the marks of what was reminded and the invites counted on the Dock, and takes that account's reminder and invite banners off the screen; a read still out stores nothing, and rows an earlier version left go at the next launch. The answers given and the invites already seen stay: they come from the user and from mail. When Google asks for fewer calls (429, 403 with a usage limit, or a server error with `Retry-After`), that account's next background read waits 5, 10, 20 and then 60 minutes, or as long as `Retry-After` says when that is longer; one that works ends the waiting. Meanwhile the calendar shows as connected, the events already read still remind, and an answer the user clicks is sent at once.
  Acceptance: With a fake clock and a fixture event at 10:30 with a Meet link, a notification with Join and Snooze 5 min is posted at 10:15 and another at 10:30; setting the lead time to 30 minutes moves the first to 10:00; a declined event and an all-day event post nothing; a new fixture invite posts one banner whose Yes makes the REQ-ATT-23 patch, and on an ungranted account opens Fini at the explanation sheet with no API call, in a new window when none is open; an invite from a sender in the Screener posts nothing; with Badge only an invite raises the Dock count by one until it is read, across a relaunch; an answer that fails after the permission is given, comes while another is being sent or asked about, comes from a banner older than the launch, or is for a removed account posts one notification saying it was not sent; with an account's calendar turned off after a reminder, no event, mark or banner of it is left; with a fake Google that refuses every read, the reads come at 0, 5, 15, 35 and 95 minutes, and the 10:30 event still reminds.
- **REQ-SET-24** Undo history accepts 50–500 actions (default 50) and the undo toast defaults to five seconds.
  Acceptance: The Undo history stepper cannot go below 50 or above 500; with defaults, running Done shows the toast for 5 s.

## Cross-file dependencies

| File | What 12 needs |
|---|---|
| 14 | REQ-PLT-07 asks for notification permission "when the user first turns notifications on". With Critical banners on by default (D37), 12 asks once after the first account is added (D93); REQ-PLT-07's statement and Acceptance should say that. |
| 15 | REQ-SEC-19 names scopes `label`, `triage` and `draft`; it should use 08's `write:labels`, `write:triage` and `write:drafts` (SET review finding 3). |
| 09 | No new bindings. 12 uses `keyboard.preset`, the `fini` and `superhuman` presets and the 1,500 ms chord window as 09 defines them. 09's "Changes other files must make" gives the slider range as 500–2000 ms; 12 uses 1000–2500 ms as the SET review requires (D6 rejects a 1000 ms default, so a 500 ms setting is not offered). 09 should restate the range to match. |

## References

- Apple HIG, Settings: https://developer.apple.com/design/human-interface-guidelines/settings
- Mimestream (native Gmail client settings panes): https://mimestream.com
- Superhuman (few settings, strong defaults, undo send): https://superhuman.com
- Gmail API, `users.settings.sendAs` (signatures, aliases): https://developers.google.com/gmail/api/reference/rest/v1/users.settings.sendAs
- Apple, Mail Privacy Protection (contrast for remote-content handling): https://support.apple.com/guide/mail/use-mail-privacy-protection-mlhl03be2866/mac
- Apple, `SMAppService` for login items: https://developer.apple.com/documentation/servicemanagement/smappservice
- Apple, Time Sensitive notifications entitlement: https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.usernotifications.time-sensitive
- HEY Screener (first-time sender gate): https://www.hey.com/features/the-screener/
- Model Context Protocol specification: https://modelcontextprotocol.io/specification
