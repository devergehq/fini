# 03 — Inbox and triage (TRI)

Status: revised after review 1, 2026-12-10. Depends on `01-user-and-principles.md` (the four mail classes and the principles). This file names commands, not keys: `09-keyboard-commands.md` is the single source of truth for every key binding (D29).

## Context

Triage is the core loop of Fini: open the app, see what needs Patrick across every account, clear it by keyboard, and close the app at inbox zero. Superhuman proved the loop (`E` to mark done, an Important split, nothing in the way). HEY proved that most mail should never reach the main view at all (Screener, Feed, Paper Trail). Fini combines the two across several accounts, and adds a deterministic classifier plus an optional agent.

The four mail classes from `01-user-and-principles.md` drive everything here:

| Class | Short name | View | Label (Gmail) |
|---|---|---|---|
| 1 Critical | Critical | Critical band, pinned at the top of every inbox view (see "Where the Critical band appears") | `Fini/Critical` |
| 2 Important notification (and person-to-person mail) | Important | Important | `Fini/Important` |
| 3 Unimportant notification | Notifications | Other › Notifications | `Fini/Notification` |
| 4 Marketing and announcements | Marketing | Other › Marketing | `Fini/Marketing` |

### Classes are per message; views list threads

Classes are labels on messages, and every view lists threads. A thread is placed by this rule (REQ-TRI-43):

1. A thread-level user override (stage 1, set with the Reclassify… command) wins over everything.
2. Otherwise the thread shows in the **highest class held by any of its messages that still carry `INBOX`**, in the order Critical > Important > Notifications > Marketing.
3. A starred thread of a non-critical class also shows in Important (REQ-TRI-05).
4. A done thread revived by a new message is placed by rule 2 using only the messages that carry `INBOX`, so a done thread of Important mail revived by a CI message shows in Notifications, and a CI thread whose latest reply is critical shows in the Critical band.

### Views

```
┌ Sidebar ───────────────┐ ┌ List ───────────────────────────────────────┐
│ Inbox (unified)     12 │ │ ▲ CRITICAL (2) ─ pinned, critical.bar edge  │
│   Important          7 │ │   Deverge · DocuSign · Contract to sign     │
│   Other             41 │ │   Personal · Google · New sign-in, Windows  │
│     Notifications   33 │ │   1 possibly critical                       │
│     Marketing        8 │ │ ─────────────────────────────────────────── │
│ Screener             3 │ │ Important (7)                               │
│ Starred                │ │   Client A · GitHub · Review requested #812 │
│ Snoozed                │ │   Deverge · Vercel · Production deploy fail │
│ Muted                  │ │   ...                                       │
│ ── Accounts ──         │ └─────────────────────────────────────────────┘
│ ● Personal             │   footer: Done · Star · Snooze · Undo (keys: 09)  
│ ● Deverge              │
│ ● Client A        ⚠    │
└────────────────────────┘
```

- **Inbox (unified)** shows the Critical band, then the Important view. This is the default view and the frames `Window — Unified Inbox` and `Window — Critical Lane` in the design manifest.
- **Other** shows classes 3 and 4 together, with **Notifications** and **Marketing** as sub-views (frame `Window — Notifications Lane`).
- **Screener** holds first-time senders awaiting a decision (frame `Window — Screener`).
- **Starred, Snoozed, Muted** are label views.
- **Possibly critical** is a generated view listing every possibly-critical item in the scan's scope: the Screener, Important, Other › Notifications and Other › Marketing (REQ-TRI-39).
- **Accounts** filter any view to one account.

### Where the Critical band appears

The Critical band is pinned at the top of every **inbox view**: the unified inbox (Important), Other, Other › Notifications, Other › Marketing and the Screener, whether unfiltered or filtered to one or more accounts. Wherever Patrick is triaging, critical mail is above it. The band does **not** appear in label and search views (Starred, Snoozed, Muted, Screened Out, All Mail, search results), because those views answer a specific question and the band would pollute the answer. Critical mail never sits in the Screener's own list, because it bypasses the Screener (REQ-TRI-18); the band above the Screener is the same band as everywhere else. In every place it appears, the band header carries the possibly-critical count line (REQ-TRI-39).

**The Critical lane (D139).** Clicking the band header, or `g c`, opens the band out into the Critical lane, a list of the critical threads. It has tabs Critical / Waiting on you / Done today; the last two show counts and have no list until M2. The lane is not a separate tab replacing the band: the band stays pinned over every inbox view. Rows in every list carry a reason chip taken from what classed them: a red "! Contract", "! Money due" or "! Security" from an authenticated critical detector, or a neutral "Failed", "Invoice", "Digest" or "Alert" from a notification pack. Other › Notifications is one list (D169): its top bar only filters it, All · Unread, and Marketing is its own sidebar row. A notification Gmail marks Important still carries the "Needs you" chip.

**New senders in the band (D148).** A band item whose thread is still waiting in the Screener is marked "New sender", because nobody has screened its sender in.

### Commands and their Gmail effect

Key bindings are owned by `09-keyboard-commands.md` (D29), which is the single source of truth for every key. This file names commands only; wherever a command is named below, its key is the one 09 assigns ("key: see 09-keyboard-commands.md").

| Command | Gmail effect | Reversal |
|---|---|---|
| Done | `threads.modify` remove `INBOX` | add `INBOX` |
| Move to Inbox | `messages.untrash` for what is in Trash; add `INBOX`, remove `SPAM` (which messages: D248) | restore labels |
| Star | toggle `STARRED` on the latest message that is not a draft (D241) | toggle back |
| Mark read / unread | toggle `UNREAD` (mark read removes it from every message of the thread; mark unread adds it to the latest message that is not a draft, D241) | toggle back |
| Snooze… | add `Fini/Snoozed`, remove `INBOX`; due time stored (see REQ-TRI-21) | remove `Fini/Snoozed`, add `INBOX` |
| Mute thread | add `Fini/Muted`, remove `INBOX` | remove `Fini/Muted`, add `INBOX` |
| Reclassify… (then choose class 1–4) | replace `Fini/<class>` | restore previous class label |
| Screen in / Screen out (in Screener) | remove `Fini/Screener`; Screen out also removes `INBOX` and adds `Fini/Screened Out` | restore labels |
| Move to Trash | `messages.trash` (Gmail's own Delete), with `INBOX` removed | `messages.untrash`, add `INBOX` |
| Report spam | add `SPAM`, remove `INBOX` | remove `SPAM`, add `INBOX` |
| Label… (then choose a label) | add the label to every message, or remove it when every selected thread has it; `INBOX` stays as it is | restore what each message had |
| Move to… (then choose a label) | add the label to every message and remove `INBOX`, in one change | restore what each message had |
| Undo | reverses the last action above | n/a |
| Redo | repeats the last undone action that changed labels only (not Reclassify or a Screener decision) | Undo |
| Next thread / Previous thread | none | n/a |
| Open thread | marks read per the Settings default | n/a |
| Go to Important (unified inbox) | none | n/a |
| Go to Other (repeating cycles Other › Notifications › Marketing) | none | n/a |
| Go to Screener | none | n/a |
| Go to Starred | none | n/a |
| Go to Snoozed | none | n/a |
| Go to Muted | none | n/a |
| Go to All Mail | none | n/a |
| Open Possibly critical | none | n/a |

Where a command has a provider effect, it applies to every account in view; with "Local only" state storage (REQ-TRI-47) the `Fini/*` labels are kept in the local store instead.

**Constraints this file hands to `09-keyboard-commands.md`** (09 records the conflict check against macOS, Gmail and Superhuman):

- **Reclassify… must not be bound to `C`.** `C` is Compose in both Superhuman and Gmail, so a reclassify on `C` would open a composer when Patrick meant to reclassify, or reclassify when he meant to compose. Compose keeps `C` (D14). Reclassify's key must also avoid Gmail's and Superhuman's other core triage keys (label, move, archive, star, snooze, reply, reply-all, forward, spam, trash).
- **Mark read / unread must not take Undo's key.** VISION binds undo to `U`; Superhuman uses `U` for read/unread, which is a muscle-memory collision 09 must resolve explicitly.
- **Every view listed above needs a Go to command with a key**, because VISION's MVP item 5 requires go-to navigation; VISION's `G I` / `G O` for the Important/Other split is the starting proposal 09 checks.
- **Next thread / Previous thread** need single keys usable in both the list and the reader; VISION's `J`/`K` is the starting proposal.
- **Open Possibly critical** needs a single key, because REQ-TRI-39 requires one key from the inbox top.

For Microsoft 365 and IMAP accounts (later tiers, see `02-accounts-providers.md`) the same actions map to: Done = move to Archive; Star = flag; Read = the `\Seen` flag or Graph `isRead`; class, snooze and mute = categories (Graph) or keywords (IMAP) with the same names.

## How classification works

Classification runs on every new message during sync, before the message is shown, so a message never appears in one view and then jumps to another because of the deterministic layer. It is a fixed pipeline, and the first stage that returns a class wins, with one exception: an authenticated critical detector match outranks stages 2 and 3 (see the rules below).

| Order | Stage | Source of decision | Examples |
|---|---|---|---|
| 1 | **User override** | The user reclassified this thread | Reclassify… → Critical on a thread |
| 2 | **User rules** | Rules in Settings › Inbox & Triage, matched on account, from address or domain, to/alias, subject, List-Id, any header | `List-Id: <ci.example.github.com>` → Notifications |
| 3 | **Sender memory** | The class the user last chose for this sender or List-Id, when they ticked "always for this sender". On a mailing list's mail the list's class wins, and the address's counts when the list has none (D217) | Reclassifying a Substack issue to Marketing with "always" |
| 4 | **Critical detectors** | Shipped detector packs (data files, editable) for security, money, legal | Google/Microsoft/GitHub/Apple sign-in and password alerts; GitHub security alerts; DocuSign and Adobe Sign envelopes; Stripe/Xero "payment failed", "overdue"; ATO notices |
| 5 | **Notification packs** | Shipped packs for common services, reading service-specific headers | GitHub `X-GitHub-Reason: review_requested` or `assign` or `mention` → Important; `ci_activity`, `push`, `subscribed` → Notifications. Vercel/Netlify/Fly "deploy failed" → Important; "deployed" → Notifications |
| 6 | **Agent** | A registered MCP agent applied an `ai/class/*` label | Bob decides a vendor mail is an invoice → Important |
| 7 | **Header heuristics** | Standard headers and Gmail categories | `List-Unsubscribe` with `Precedence: bulk` or `CATEGORY_PROMOTIONS` → Marketing; `Auto-Submitted: auto-generated`, `List-Id`, `Precedence: list`, `CATEGORY_UPDATES`, `CATEGORY_SOCIAL`, `CATEGORY_FORUMS`, or a `noreply`/`no-reply` sender → Notifications |
| 8 | **Default** | None of the above | Mail with no list or bulk headers from a screened-in sender → Important; anything else → Notifications |

Rules about this pipeline:

- **Critical detectors require authentication.** A detector match counts only when DKIM passes with a domain aligned to the detector's sender domain (per Gmail's `Authentication-Results`, re-verified with `mail-auth`). A match that fails alignment is classed Important and flagged "looks like a security alert but failed authentication" in the row and the metadata panel.
- **An authenticated critical detector match overrides user rules and sender memory.** A broad rule such as `from: *@github.com → Notifications`, or "always Marketing" for stripe.com, must not send a GitHub security alert or a Stripe "payment failed" to Other. When stage 4 matches with authentication, it wins over a stage 2 or 3 result. The only exception is a user rule with the option **"Also applies to critical mail"** ticked, which is off by default for every rule. Sender memory has no such option. When the override happens, the message's classification reason records the rule or memory entry that was overridden, for example "Critical detector: GitHub security alert (overrode rule 'GitHub → Notifications')". A stage 1 thread override by the user still wins, because it is a decision about that specific thread. (REQ-TRI-41, D17.)
- **Agents sit below user rules and detectors.** An agent may raise a message's class (for example Notifications → Critical) at any time, but may not lower a class set by stages 1–5. This stops a hostile email from instructing an agent to bury a real security alert.
- **Agent results can arrive late.** If an agent reclassifies a message after it is shown, the row moves with a short "moved by Bob" marker, and never while the row is selected or under the pointer.
- **The class is written to Gmail** as a `Fini/<class>` label (`Fini/Critical`, `Fini/Important`, `Fini/Notification`, `Fini/Marketing`), nested under one top-level `Fini` label and shown in Gmail's label list, so every device running Fini and every agent agrees, Fini's decisions can be seen in Gmail, and Gmail search `label:fini-critical` works on the phone. Every Fini label (`Fini/Done`, `Fini/Snoozed`, `Fini/Muted`, `Fini/Screener`, `Fini/Screened Out`, rule labels) sits under the same parent, which Fini creates before the first child so Gmail draws a tree. Labels are created with the name alone: Gmail refused `labels.create` carrying the hide fields (Fini 0.1.4). Fini 0.1.5 and earlier wrote flat names (`fini/class/important`, `fini/done`); on the first label listing after launch Fini renames each such label in place with `labels.patch`, so its id, and every message carrying it, is unchanged, and never creates a new label beside an old one (Gmail label names are case-insensitive). Until a label is renamed, its old name reads as the same label. The hidden state-record label keeps its name `fini/state` (see Limitations). This holds for accounts whose state storage is "On this account"; accounts set to "Local only" keep the class in the local store (REQ-TRI-47).
- **Gmail's own `IMPORTANT` marker** is used only at stage 8: unclassified mail carrying `IMPORTANT` is classed Important. It never overrides stages 1–7, because Gmail marks much CI mail as important. This narrows VISION's definition `Important = IMPORTANT ∪ STARRED ∪ rules`; see the design decisions table and D12.
- **"Unclassified" means decided at stage 7 or 8.** No user, rule, detector, pack or agent claimed the message; only generic headers or the default placed it. The classification reason shows "Unclassified (header heuristic)" or "Unclassified (default)". (REQ-TRI-33.)

### Possibly critical

Deterministic detectors cannot recognise every contract or demand for money, especially from a human sender. A keyword scan acts as the safety net:

- **Scope:** every inbox message that is not Critical, in the Screener and in every non-critical class (Important, Notifications, Marketing), whatever stage decided its class. The only exception is a thread the user reclassified by hand (stage 1), because that is a deliberate decision.
- **What is matched:** the subject, the plain-text body (the text part, or the HTML converted to text) and attachment filenames, matched case-insensitively against the shipped keyword list. That list includes at least: contract, agreement, invoice, overdue, final notice, signature, payment due, past due, legal notice, statement of work (D122). Like the detector packs, the list is an editable data file.
- **What is shown:** a "possibly critical" marker on the row; a count line in the Critical band header, "N possibly critical", where N counts every marked item in the scan's scope (Screener, Important, Notifications and Marketing, so an Important-class thread counts too), which the Open Possibly critical command (or clicking it) opens as the Possibly critical view; and inclusion in the Dock badge count for items waiting in the Screener (REQ-TRI-40).
- **How it is dismissed:** promoting the item to Critical (Reclassify… → Critical), reclassifying it, screening the sender in or out, or marking it done clears the marker and removes it from the count.
- **Mail that cannot be sorted** carries the marker too, without a keyword: nothing rules out that it is critical (REQ-TRI-50).

## Screener

Modelled on HEY's Screener.

The Screener's list has three tabs: New senders (the waiting mail, counted in senders waiting, REQ-TRI-28), Allowed (the senders allowed so far, one row each, with no count) and Blocked (Screened Out, counted in threads). Each new sender's row shows "Name <address>" and the lane the classifier would pick; the cursor row offers Allow → Inbox (`Y`), Allow → Notifications (`P`), Allow → Marketing (`M`) and Block (`N`) (D138). A blocked sender's row offers the same three Allow choices, which unblock them (REQ-TRI-48); an allowed sender's row offers Move → each other lane and Block (REQ-TRI-49). (D171.)

**Which accounts are screened (D35).** The Screener is on by default for accounts whose Ownership is Mine (personal Gmail and any account Patrick owns for himself), and off by default for Workspaces Patrick administers and for client Workspaces; the user can turn it on for any account in Settings (`inbox.screener_scope`, `12-settings.md`). On an account with the Screener off, mail from a first-time sender is classified as usual and goes straight to its class's view. D35 reconciles D53 (Screener default scope) with D2: D53's narrower default stands, and D2's "every account" is superseded.

A **first-time sender** is an address (or, for mailing lists, a List-Id) that is not on the account's screened-in list, has no prior Screener decision, and is not matched by a user rule. What the account sent, also to the user themselves, has none: it is never screened (D243).

- **Seeding.** On first connection, Fini seeds the screened-in list from the last 24 months of the account's mail, using:
  1. every recipient of the account's Sent mail;
  2. every sender of received mail that the user read, starred or replied to (a message without `UNREAD`, a message with `STARRED`, or a message in a thread that contains a message the user sent).
  The second source matters because machine senders (notifications@github.com, Vercel, Stripe, Xero) never appear in Sent. (REQ-TRI-17, REQ-TRI-36.)
- **Existing mail is not screened.** Mail already in the inbox when an account is connected keeps its place: it is classified, but it never receives `Fini/Screener`. The Screener applies only to mail that arrives after connection. (REQ-TRI-37.)
- **Machine mail that the pipeline recognises bypasses the Screener.** A message whose class was decided at stage 1, 2, 3, 4 or 5 (user override, user rule, sender memory, critical detector or notification pack) is never held in the Screener. A GitHub `review_requested` mail from a never-seen sender on day one goes straight to Important. Only mail decided at stages 6–8 from a first-time sender is screened. (REQ-TRI-35.)
- A screened message gets `Fini/Screener` and stays in Gmail's `INBOX`. Fini shows it only in the Screener view, not in Important or Other. Keeping `INBOX` means the Gmail phone app still shows it, so nothing is lost if Fini is not running.
- **Critical bypasses the Screener.** A message classed Critical by an authenticated detector appears in the Critical band even from a first-time sender, with a "new sender" marker.
- **A possibly-critical item in the Screener is visible from the inbox top.** It is counted in the Critical band header line and in the Dock badge, so a contract from a new human sender is never visible only in the Screener. (REQ-TRI-38 to REQ-TRI-40.)
- Screen in asks which class this sender's future mail should default to (Important by default; classes 2, 3 or 4 can be picked), like HEY's Imbox/Feed/Paper Trail choice. The waiting messages move to that class, and later mail from the sender skips the Screener.
- Screen out removes `INBOX` from the sender's existing mail, adds `Fini/Screened Out`, and does the same automatically for that sender's future mail at sync. Mail through a mailing list goes by its List-Id and by its address, and a block on either wins (D213). Screened-out mail is still in All Mail, search and the Screened Out view.
- Screener decisions are stored per account in the local store and, for accounts whose state storage is "On this account", mirrored to the account's `fini/state` message (see Limitations), so they survive a reinstall. The mirror is the target and not built yet: today they are only on this Mac (REQ-TRI-47).

## Notifications when Fini is in the background

"Impossible to miss" must hold when the Fini window is not in front. When a message classed Critical or Important arrives at sync, Fini posts (under the default settings) a macOS notification through the platform notification trait (`14-platform-architecture.md`). The notification shows the account, the sender and the subject, and clicking it brings Fini forward with that thread open. Notification posting is configurable per class in Settings › Notifications. The defaults are Critical: Banner + sound; Important: Banner; Notifications and Marketing: None, matching the Notifications pane in `12-settings.md`. A per-account override and a "Notify for possibly critical in Screener" toggle (default on) sit in the same pane. (REQ-TRI-42, D37; D37 supersedes D19's "Important off".)

When Fini is not running at all, no classification and no notification happens (see Limitations).

## Fini state on accounts Patrick does not administer

Fini writes `Fini/*` labels and a hidden `fini/state` message into every account it manages. In a client's Google Workspace those writes are visible to the client's admin, fall under the client's retention and eDiscovery, and may go beyond the written consent VISION requires for client accounts. Each account therefore has a setting, **Settings › Accounts › Store Fini state on this account: On this account / Local only** (the setting and the `fini/state` message are the target and not built yet, REQ-TRI-47; until then the ownership chosen for the account decides):

- **On this account** (default for personal Gmail and Workspaces Patrick administers): `Fini/<class>`, `Fini/Screener`, `Fini/Screened Out`, `Fini/Snoozed`, `Fini/Muted` and the `fini/state` message are written to the provider, as described above.
- **Local only** (default for every client Workspace, that is, any Workspace domain not marked as administered by the user when the account is added): Fini creates no `Fini/*` labels and no `fini/state` message on that account. Class, Screener decisions, snooze due times and mute state live in the local store only. Gmail system effects that are the user's own triage (`INBOX` for done, screen out, snooze and mute; `STARRED`; `UNREAD`) are still applied to the provider, because they are ordinary mail actions the client's own mail app would also make.

"Local only" is one of the stated local-state exceptions allowed by REQ-USR-05. Its cost is that a second Mac or a reinstall rebuilds class and Screener state from scratch for that account, and that snoozed or muted mail on that account depends on the local store. (REQ-TRI-47, D16.)

## Inbox zero

When a view has no messages, it shows a calm empty state: the view name, "Nothing here", the time of the last successful sync for each account in view, and any account that is not healthy. No illustration, no celebration. If the Critical band is empty it collapses to a one-line "No critical mail" marker so the user knows it was checked, not hidden.

## Scope: MVP and later

VISION marks snooze "(later)" and lists only the Important/Other split for triage at MVP. This file promotes the four-class classifier, the Screener, mute and snooze into the MVP. Snooze and mute are small once the label and undo machinery exists, and the Screener and classes carry principle 2 of `01`. Recorded as D13 and posted to Patrick.

| Milestone | Requirements |
|---|---|
| MVP | REQ-TRI-01 to REQ-TRI-52 (every requirement in this file) |
| Later | Microsoft 365 and IMAP mappings of these actions (owned by `02-accounts-providers.md`); mirroring rules to Gmail filters (D7); an always-on worker that enforces mute and snooze and posts critical notifications while no Mac runs Fini |

`16-roadmap.md` maps these to milestones.

## Design decisions

| Decision | Chosen | Rejected options and why |
|---|---|---|
| Done semantics | Remove `INBOX` (archive), matching Superhuman | `Fini/Done` label that leaves mail in Gmail's inbox: Gmail on the phone would never reach zero and the two clients would disagree. *Awaiting Patrick's confirmation, D1* |
| Class storage | `Fini/<class>` labels on Gmail, or the local store for "Local only" accounts | Local-only class everywhere: breaks "server is the source of truth", and agents on another machine would disagree. Labels everywhere including client Workspaces: writes into mailboxes Patrick does not administer without clear consent (D16). Gmail's own categories: cannot be created or renamed, and they do not separate urgent from noise |
| Critical presentation | A pinned band at the top of every inbox view (unified/Important, Other and its sub-views, Screener), not in label or search views | A separate Critical tab: a tab can be ignored, which is the failure this class exists to prevent. Notifications alone: transient. The band in label and search views as well: pollutes answers to specific questions |
| Important view definition | `Fini/Important` ∪ starred non-critical inbox threads; Gmail's `IMPORTANT` counts only at stage 8 for otherwise unclassified mail | VISION's `IMPORTANT ∪ STARRED ∪ rules`: Gmail marks much CI and notification mail `IMPORTANT`, so class 3 noise would flood Important and defeat the split. Recorded as D12 and posted to Patrick |
| Other split | Notifications and Marketing as sub-views of Other | Two top-level views: adds a key and a sidebar row for mail the user wants to ignore. One merged Other only: loses the bulk-clear of marketing |
| Classifier order | User > rules > memory > detectors > packs > agent > headers > default, with authenticated detectors outranking rules and memory unless a rule opts in | Agent first: makes the deterministic layer advisory, and opens prompt-injection demotion. Headers first: a newsletter from a client contact would outrank a user rule. Strict first-match order with no detector override: a broad rule silently buries security alerts (D17) |
| Thread placement | Highest class among the thread's inbox messages, thread override wins | Latest message's class: a critical reply followed by a bot comment would drop out of the band. Class of the first message: a revived thread would keep a stale class |
| Screener default | On for accounts with Ownership = Mine, off for administered and client accounts (D35, reconciling D2 and D53); seeded from Sent recipients plus senders read, starred or replied to; recognised machine mail bypasses it; existing mail is never screened | Off by default: new human senders and unknown bulk senders would land straight in Important. Seeding from Sent only: machine senders never appear in Sent, so GitHub and deploy mail would be screened on day one. On without seeding: hundreds of decisions on day one (D15) |
| Screener effect | Keep `INBOX`, add `Fini/Screener` | Remove `INBOX` like HEY: unscreened mail, possibly from a new client, would disappear from the phone too |
| Key bindings | Owned by `09-keyboard-commands.md`; this file names commands and hands 09 constraints (D29) | Keys assigned here: two files would drift, and the first draft's `C` for reclassify collided with Compose in Gmail and Superhuman (D14) |
| Background alerting | macOS notification for Critical by default | No notifications (Superhuman's calm default): critical mail would be missable whenever another app is in front |
| Undo model | Local action stack replaying inverse label changes | Provider history rollback: Gmail has no transactional undo. Confirmation dialogs: slow, and the opposite of Superhuman's feel |
| Snooze and mute | Fini labels plus local enforcement, in the MVP (D13) | Gmail's native snooze and mute: not available through the public Gmail API. Deferring both: triage without them pushes Patrick back to Gmail web for two daily actions |

## Limitations and how they are overcome

| Limitation | Effect | How Fini overcomes it |
|---|---|---|
| The public Gmail API exposes no snooze and no mute | Gmail web and the phone do not treat Fini's snoozed or muted threads natively | `Fini/Snoozed` and `Fini/Muted` labels carry the state to every device; Fini enforces them at sync. While no Fini instance runs, a muted thread's new message stays in Gmail's inbox until the next sync removes it. An always-on worker (later milestone) closes this gap |
| Snooze due times have no server field | The due time lives in the local store | The due time is also written into one hidden state message per account, labelled `fini/state`, holding snooze due times and Screener decisions as JSON, so a second machine or reinstall recovers it; the label keeps the name `fini/state` and stays hidden (it is not one of Fini's decisions, and an older Fini on another machine finds it by that exact name); if lost, the thread returns at the next launch, never later. Not written for "Local only" accounts. This is the target and not built yet: today a reinstall loses the due times (REQ-TRI-47) |
| Rules run only while Fini runs | Classification lags when the Mac is asleep | On wake, a backlog sync classifies everything before showing the list; rules expressible as Gmail filters (from, to, subject, `list:`) can optionally be mirrored to Gmail filters so they run server-side (needs the `gmail.settings.basic` scope; off by default, D7) |
| Critical alerting needs Fini running | While Fini is not running, `Fini/Critical` is never applied and no notification is posted, so a contract or security alert arriving overnight is visible only as ordinary Gmail inbox mail | Critical alerting depends on the Gmail phone app's own notifications while Fini is not running. On launch, Fini classifies the backlog first and posts one summary notification "N critical arrived while Fini was closed". An always-on worker (later milestone) closes this gap |
| Deterministic classification misfiles some mail | A critical item could fall into Notifications, Marketing or the Screener | Detectors are tuned for recall and outrank broad rules; the possibly-critical scan covers the Screener and every non-critical class, is counted in the Critical band header and the Dock badge, and opens with one key; reclassify teaches the sender in one keystroke |
| Writing to client-owned mailboxes | `Fini/*` labels and the `fini/state` message are visible to a client's admin and fall under the client's retention and eDiscovery, which may exceed the written consent given | Per-account "Store Fini state on this account" setting, "Local only" by default for client Workspaces; local-only state is a stated exception to REQ-USR-05 |
| Gmail rate limits (6,000 quota units per user per minute, REQ-PRV-39) | Bulk done of thousands of messages is throttled | Bulk actions use `messages.batchModify` in batches of 1,000 message IDs, are applied optimistically, and show progress |
| Thread-level vs message-level labels | A new message in a done thread comes back to the inbox | That is the intended behaviour, as in Gmail and Superhuman, except for muted threads; the revived thread is placed by the thread placement rule |

## Requirements

- **REQ-TRI-01** The default view is a unified inbox that merges inbox mail from all connected accounts into one list sorted by most recent message time.
  Acceptance: With three accounts each holding inbox mail, the default view lists threads from all three interleaved in descending order of latest message time.
- **REQ-TRI-02** Each row in any list shows the account it belongs to as an account colour marker and the account's name (D215). The marker is a 3 pt stripe at the row's left edge, with the name and the address in its tooltip, drawn whenever more than one account is in view (D170).
  Acceptance: In a list containing threads from three accounts, every row shows a colour marker, and in its tooltip the name, matching its account in Settings › Accounts.
- **REQ-TRI-03** Any view can be filtered to a single account, or a chosen subset of accounts, from the sidebar or by keyboard, and the filter persists across launches.
  Acceptance: Selecting one account in the sidebar shows only that account's threads in Important, Other and Screener; after quitting and relaunching, the same filter is active and shown in the toolbar.
- **REQ-TRI-04** Critical mail appears in a pinned band at the top of every inbox view (the unified inbox, Other, Other › Notifications, Other › Marketing and the Screener), unfiltered or filtered to any accounts, with a distinct `critical.bar` edge and count; the band does not appear in Starred, Snoozed, Muted, Screened Out, All Mail or search results. A thread in the band is listed in the band only, never again among the rows below it (D159).
  Acceptance: With one critical thread and 500 other inbox threads, the critical thread is visible at the top of the list without scrolling in each of the unified inbox, Other, Other › Notifications, Other › Marketing and the Screener, with the band header showing the count 1; opening Starred or a search shows no band.
- **REQ-TRI-05** The Important view shows inbox threads of the Important class (important notifications and person-to-person mail), plus any starred inbox thread of a non-critical class.
  Acceptance: A starred marketing thread and an unstarred important thread both appear in Important; an unstarred notification thread does not.
- **REQ-TRI-06** The Other view shows unimportant notifications and marketing, with Notifications and Marketing available as sub-views that each list only their class.
  Acceptance: Opening Other lists classes 3 and 4 together; opening Other › Marketing lists only class 4 threads; opening Other › Notifications lists only class 3 threads.
- **REQ-TRI-07** Each new message is classified by the ordered pipeline (user override, user rules, sender memory, critical detectors, notification packs, agent, header heuristics, default); the first stage that decides sets the class, except that an authenticated critical detector match outranks user rules and sender memory as REQ-TRI-41 states.
  Acceptance: A test suite of 100 fixture messages, each designed to be decided by a specific stage, produces the expected class and deciding stage for all 100, including at least five fixtures where an authenticated detector overrides a rule or sender memory.
- **REQ-TRI-08** The deterministic classification stages complete before a new message is shown in any list.
  Acceptance: Across a sync of 1,000 new fixture messages, no message is rendered in a list before its class is assigned, verified by an instrumented build that logs render-before-classify events (zero expected).
- **REQ-TRI-09** Header heuristics read at least `List-Id`, `List-Unsubscribe`, `Precedence`, `Auto-Submitted`, the sender local part (`noreply` variants) and Gmail category labels.
  Acceptance: Fixture messages carrying each header alone produce the class given in the pipeline table: `List-Unsubscribe` with `Precedence: bulk` gives Marketing, and `Auto-Submitted: auto-generated` gives Notifications.
- **REQ-TRI-10** Critical detector and notification packs are data files shipped with the app, editable and extendable by the user, and include at least GitHub, Google, Microsoft, Apple, Stripe, Xero, DocuSign, Vercel and the Australian Taxation Office.
  Acceptance: The packs directory contains one file per listed service; adding a new pack file with a sender and subject pattern reclassifies matching fixture mail without rebuilding the app.
- **REQ-TRI-11** A critical detector match counts only when DKIM passes with a domain aligned to the detector's sender domain; otherwise the message is classed Important and flagged as a failed-authentication lookalike.
  Acceptance: A fixture Google sign-in alert with a valid aligned DKIM signature lands in Critical; the same message with the signature stripped lands in Important with the lookalike flag shown in the row.
- **REQ-TRI-12** An agent may raise a message's class but cannot lower a class set by user override, user rules, sender memory, critical detectors or notification packs.
  Acceptance: Through MCP, an agent's attempt to set a detector-classified critical message to marketing is rejected with an error and logged; its attempt to raise a notification to critical succeeds.
- **REQ-TRI-13** Agent classifications are written as `ai/class/*` labels, recorded in the audit log, and can be reverted per agent in bulk.
  Acceptance: After an agent classifies 20 messages, the audit log lists 20 entries for that agent, and "Revert all by this agent" restores all 20 to their prior classes.
- **REQ-TRI-14** For an account whose state storage is "On this account", the resolved class of every inbox message is stored on Gmail as exactly one `Fini/<class>` label (`Fini/Critical`, `Fini/Important`, `Fini/Notification` or `Fini/Marketing`), nested under a `Fini` label created before it and shown in Gmail's label list; for a "Local only" account it is stored only in the local store. An account holding the flat labels of Fini 0.1.5 and earlier (`fini/class/*`, `fini/done` and the like) has them renamed in place to their `Fini/…` names, keeping their label IDs, and reads either name as the same label until then.
  Acceptance: For any classified message on an "On this account" account, `messages.get` returns exactly one `Fini/<class>` label ID; `labels.list` returns a `Fini` label created before it, and neither carries `labelHide`; on a "Local only" account, `labels.list` returns no `Fini/` label. On an account holding `fini/class/important` on a message, the first sync leaves the same label ID named `Fini/Important` on that message, with no second label created.
- **REQ-TRI-15** The user can reclassify a thread with the Reclassify… command followed by a class choice (key: see 09-keyboard-commands.md) and optionally make the choice apply to all future mail from that sender or, for mail through a mailing list, from that List-Id; on that list's mail it wins over a class the sender's address has (D217). Reclassify… is not bound to Compose's key.
  Acceptance: Running Reclassify… → Marketing moves the thread to Marketing within one frame, and the Compose key still opens the composer; choosing "Always for this sender" then classes the next fixture message from that sender as Marketing at stage 3. The same choice on a list's mail from a sender whose address is set to Important classes the list's next mail from them as Marketing, also after a relaunch, and their direct mail as Important.
- **REQ-TRI-16** On an account where the Screener is on, first-time senders' messages that no stage from 1 to 5 decided go to the Screener view, keep Gmail's `INBOX` label, and do not appear in Inbox, Important, Other, Other › Notifications or Other › Marketing until screened in, also after a relaunch or a stale label echo from Gmail; by default the Screener is on for accounts with Ownership = Mine and off for administered and client accounts (D35), and the user can turn it on for any account.
  Acceptance: A plain message with no list headers from a never-seen address to a Mine account with default settings shows only in Screener in Fini, carries `INBOX` and `Fini/Screener` in Gmail, and is absent from Important and Other; the same message to a client Workspace account with default settings appears in Important, not in the Screener, and carries no `Fini/Screener` label; after turning the Screener on for that client account, the next such message goes to the Screener.
- **REQ-TRI-17** When an account is first connected, every recipient of the account's Sent mail from the last 24 months is marked screened in.
  Acceptance: After connecting a fixture account whose Sent mail has 50 distinct recipients, a new message from any of those 50 bypasses the Screener.
- **REQ-TRI-18** Critical-class mail from a first-time sender bypasses the Screener and appears in the Critical band with a "new sender" marker.
  Acceptance: A DKIM-aligned DocuSign envelope from a never-seen sender appears in the Critical band, shows the "new sender" marker, and is absent from the Screener.
- **REQ-TRI-19** Screen in sets the sender's default class, moves their waiting mail into that class, and sends their later mail straight to that class, unless it comes through a mailing list the user blocked (D213); Screen out removes `INBOX` from their existing and future mail and adds `Fini/Screened Out`.
  Acceptance: Screening in a sender with two waiting messages and choosing class 3 moves both to Other › Notifications and removes `Fini/Screener` from both; the next message from that sender goes straight to Notifications and never appears in the Screener. Screening out a sender with three waiting messages removes `INBOX` from all three in Gmail; a fourth message from them arriving later never appears in any inbox view and is listed under Screened Out.
- **REQ-TRI-20** Done removes `INBOX` from the whole thread on the provider and selects the next thread in the list.
  Acceptance: Running Done on a thread removes it from the list, selects the thread below it, and within 60 seconds Gmail web shows the thread in All Mail without the Inbox label.
- **REQ-TRI-21** Snooze… offers preset times (later today, tomorrow morning, next week, custom) and returns the thread to the inbox at the chosen time while Fini runs, or at the next launch after the due time.
  Acceptance: Snoozing a thread for two minutes removes it from the inbox and adds `Fini/Snoozed`; after two minutes it reappears at the top of its view with `INBOX` restored and `Fini/Snoozed` removed.
- **REQ-TRI-22** Star toggles `STARRED` and a starred thread appears in Important while it remains in the inbox.
  Acceptance: Starring a Notifications thread adds `STARRED` in Gmail and moves the thread to Important; unstarring returns it to Notifications.
- **REQ-TRI-23** Mute thread removes the thread from the inbox and keeps any new message in that thread out of the inbox at sync, unless the new message is classed Critical.
  Acceptance: After muting a thread, a new reply to it arrives with `INBOX` removed by Fini at the next sync and does not appear in any inbox view; a critical-class reply does appear in the Critical band.
- **REQ-TRI-24** Every triage action (done, star, read or unread, snooze, mute, reclassify, screen in or out, bulk actions) applies in the UI optimistically, is queued to the provider, retries on transient failure, and reverts with a visible error if the provider rejects it. A change is saved on this Mac right after the press and is kept by a quit (decisions.md D242). It goes to the provider about a second after the last press, and about 5 seconds after the first at the latest (D246). A class the user gave a thread is undone with its labels when the provider refuses it: the class the user gave before counts again, or else the one the mail is sorted into. What the user decided about a sender stays (decisions.md D256).
  Acceptance: With the network disconnected, running Done on five threads removes them at once and shows "5 changes waiting"; on reconnect the queue drains and Gmail reflects all five. A forced 403 reverts the affected row and shows an error banner, also when the change waited over a relaunch: the row then shows what Gmail has and the changes that still wait (D216).
- **REQ-TRI-25** Undo (and `Cmd-Z` outside text fields) reverses the most recent action on the one undo stack (triage actions, a send still in its undo-send hold, a discarded draft; CMP REQ-CMP-29, REQ-CMP-39), including bulk actions, and the undo stack holds at least the last 50 actions for the session across all accounts.
  Acceptance: After done, star and reclassify on three different accounts, running Undo three times restores all three to their prior state in Fini and in Gmail; a toast shows what each undo reversed.
- **REQ-TRI-26** After each triage action a toast names the action and the undo key, and stays visible for at least five seconds.
  Acceptance: Running Done shows "Done · <Undo key> to undo" for five seconds; running Undo during that time restores the thread.
- **REQ-TRI-27** The user can mark every thread in the current view done with one confirmed command, and the command excludes the Critical band unless the user includes it explicitly.
  Acceptance: Running "Mark all in view done" in Other › Marketing with 200 threads clears all 200; running it in Inbox with 3 critical and 10 important threads clears the 10 and leaves the 3.
- **REQ-TRI-28** The sidebar shows, for each view and each account, the count of unread threads, *All accounts* shows the sum of the accounts, and the Critical count is shown in `critical.text` when greater than zero. The Screener is the exception: its sidebar count and its New senders tab count the senders waiting for a decision, read or unread (D171).
  Acceptance: With 2 unread critical, 7 unread important and 41 unread other threads, the sidebar shows 2, 7 and 41 against those views, and marking one critical thread done changes 2 to 1 within one frame; with two new senders waiting, one of them with three messages and all of them read, the Screener row and the New senders tab both show 2.
- **REQ-TRI-29** The Dock badge shows the number of unread Critical plus Important threads by default, plus possibly-critical threads waiting in the Screener, read or unread (REQ-TRI-40), and the badge source is configurable (critical only, critical and important, all inbox, none). A starred inbox thread is in Important (REQ-TRI-05, REQ-TRI-22), so it counts there. By default the badge is the sidebar's Critical plus Important, what the Screener adds, and the unread inbox threads with an invite whose notification setting is "Badge only" (REQ-SET-28) that the source does not count already; every source except none adds these two.
  Acceptance: With 2 critical, 7 important and 41 other unread threads and nothing possibly critical in the Screener, the Dock badge reads 9; switching the setting to critical only changes it to 2.
- **REQ-TRI-30** An empty view shows an inbox-zero state with the view name, the last successful sync time per account in view, and any unhealthy account, and shows no illustration or celebration.
  Acceptance: Marking the last Important thread done shows "Nothing here" with per-account sync times; disconnecting one account's token adds that account's "auth needed" line to the same state.
- **REQ-TRI-31** When the Critical band is empty it collapses to a single "No critical mail" line rather than disappearing.
  Acceptance: With no critical threads and nothing possibly critical, the top of the inbox list shows exactly one "No critical mail" line of row height or less.
- **REQ-TRI-32** A reclassification by an agent after a message is shown never moves the selected row or the row under the pointer, and a moved row shows which agent moved it.
  Acceptance: While a thread is selected, an agent reclassifies it; the row stays in place until selection leaves it, then moves and shows "Moved by Bob" in its view.
- **REQ-TRI-33** Every inbox message can be shown with the reason for its class; a message is "unclassified" exactly when its class was decided at stage 7 (header heuristics) or stage 8 (default), and its reason then reads "Unclassified (header heuristic)" or "Unclassified (default)".
  Acceptance: A fixture message from an unknown bulk sender with only `List-Unsubscribe` and `Precedence: bulk` shows "Unclassified (header heuristic)" in its metadata panel; a fixture matched by a user rule shows that rule's name and is never labelled unclassified.
- **REQ-TRI-34** Bulk triage actions on more than 100 threads run in provider batches within the provider's rate limits and show progress.
  Acceptance: Marking 3,000 marketing threads done completes without any 429 response going unretried, and a progress indicator reports the count applied until finished.
- **REQ-TRI-35** A message from a first-time sender whose class was decided at stage 1, 2, 3, 4 or 5 (user override, user rule, sender memory, critical detector or notification pack) bypasses the Screener and goes to its class's view.
  Acceptance: On a freshly connected fixture account, a GitHub notification with `X-GitHub-Reason: review_requested` from never-seen `notifications@github.com` appears in Important, not in the Screener, and carries no `Fini/Screener` label.
- **REQ-TRI-36** Screener seeding on first connection also marks screened in every sender of received mail from the last 24 months that the user read, starred or replied to.
  Acceptance: A fixture account whose 24-month history holds read mail from `alerts@vercel.com`, a starred message from `billing@xero.com` and a replied-to thread from `jane@client.example`, none of them in Sent, seeds all three as screened in, and a new message from each bypasses the Screener.
- **REQ-TRI-37** Mail already in the inbox when an account is connected is classified but never moved to the Screener.
  Acceptance: Connecting a fixture account with 30 inbox messages from 30 senders who are not on the seeded list leaves all 30 in Important or Other, none in the Screener, and none carrying `Fini/Screener`.
- **REQ-TRI-38** A possibly-critical keyword scan runs on every non-critical inbox message, including the Screener and the Important, Notifications and Marketing classes, except threads the user reclassified by hand; it matches subject, body text and attachment filenames against an editable list that includes at least contract, agreement, invoice, overdue, final notice and signature, and marks matches "possibly critical".
  Acceptance: Fixtures containing "overdue" in the subject of a Marketing-class message, "final notice" in the body of a Notifications-class message, and "Agreement.pdf" as an attachment on a Screener message each show the "possibly critical" marker; the same Marketing fixture reclassified by hand to Marketing shows no marker.
- **REQ-TRI-39** The Critical band header shows a count line "N possibly critical" whenever N is greater than zero, where N counts every item marked possibly critical in the scan's scope (REQ-TRI-38): the Screener and the Important, Notifications and Marketing classes, so a possibly-critical Important-class thread counts towards N; the Open Possibly critical command, bound to a single key (or a click on the line), opens the Possibly critical view listing exactly those N items.
  Acceptance: A message from a never-seen sender with the attachment "Services Agreement.pdf" and no detector match produces the line "1 possibly critical" at the top of the unified inbox, visible without opening the Screener; adding an Important-class fixture from a screened-in sender with "invoice overdue" in the subject changes the line to "2 possibly critical"; running Open Possibly critical opens a view listing both messages, the Important-class one included.
- **REQ-TRI-40** Possibly-critical threads waiting in the Screener, read or unread, count towards the Dock badge under every badge setting except none ("critical only", "critical and important", which is the default, and "all inbox"), and a possibly-critical marker is cleared by promoting, reclassifying, screening or marking done the item.
  Acceptance: With 2 unread critical threads and the "Services Agreement.pdf" fixture waiting in the Screener, the badge reads 3 under "critical only"; screening the sender in removes it from the count and the badge returns to 2.
- **REQ-TRI-41** An authenticated critical detector match overrides a class set by a user rule or by sender memory, unless the rule has "Also applies to critical mail" ticked (off by default); the classification reason records the overridden rule or memory entry.
  Acceptance: With the rule `from: *@github.com → Notifications` (option unticked), a DKIM-aligned GitHub security alert fixture lands in Critical and its metadata panel reads "overrode rule 'from: *@github.com → Notifications'"; ticking "Also applies to critical mail" on that rule and syncing the same fixture again places it in Notifications.
- **REQ-TRI-42** When Critical-class or Important-class mail arrives, Fini posts a macOS notification that opens the thread when clicked; notifications are configurable per class in Settings › Notifications with defaults Critical: Banner + sound, Important: Banner, Notifications: None, Marketing: None (D37, which supersedes D19). A notification goes away once its mail is read, marked Done, moved out of the inbox or deleted, in Fini or on another device, also one from before a relaunch (decisions.md D267).
  Acceptance: With Fini running and another app in front and default settings, a critical fixture arriving at sync posts one banner with sound naming the account, sender and subject, and clicking it brings Fini forward with that thread open; an Important fixture posts one banner without sound; a Notifications-class fixture and a Marketing-class fixture post nothing.
- **REQ-TRI-43** A thread is placed in the highest class held by any of its messages that carry `INBOX` (Critical > Important > Notifications > Marketing), and a thread-level user override wins over that rule.
  Acceptance: A fixture thread with a Notifications CI message followed by a critical reply shows in the Critical band; a done Important thread revived by a Notifications message shows in Notifications; after Reclassify… → Important on that revived thread it shows in Important even when a further Marketing message arrives.
- **REQ-TRI-44** A Go to command, each with a key assigned in `09-keyboard-commands.md`, exists for every inbox and label view: Important, Other (repeating cycles Other › Notifications › Marketing), Screener, Starred, Snoozed, Muted and All Mail.
  Acceptance: From any list, each Go to command's key opens its view and the toolbar shows that view's name; running Go to Other three times from Important ends on Other › Marketing; every one of these commands appears in 09's keymap with a key.
- **REQ-TRI-45** Next thread and Previous thread move the selection in the list, and while reading a thread they open the next or previous thread; Open thread opens the selected thread. Keys: see 09-keyboard-commands.md.
  Acceptance: With the first of ten threads selected, running Next thread four times selects the fifth; with the fifth thread open in the reader, Previous thread opens the fourth without returning to the list.
- **REQ-TRI-46** Mark read / unread toggles a thread between read and unread by changing Gmail's `UNREAD` label, and the sidebar unread counts update optimistically. Key: see 09-keyboard-commands.md.
  Acceptance: Running Mark read / unread on a read thread adds `UNREAD` to its latest message in Gmail within 60 seconds and raises the view's unread count by one within one frame; running it again removes `UNREAD` from every message of the thread.
- **REQ-TRI-48** A blocked sender can be unblocked from the Screener's Blocked tab: its cursor row offers Allow → Inbox (`Y`), Allow → Notifications (`P`) and Allow → Marketing (`M`), the row's context menu and the palette offer Unblock Sender, and choosing a lane removes the block, puts the sender's existing mail back in the inbox in that lane, sends their later mail to it, shows a toast, and can be undone (D171). Where that mail came through a mailing list, a block of the address on it goes too, and other blocked addresses on the list stay blocked (D213). Mail whose `Fini/Screened Out` is taken off in Gmail or on another Mac leaves Blocked here too; the sender's block stays.
  Acceptance: Blocking a sender, then pressing `P` on their row in Blocked shows "Unblocked … → Notifications · U to undo", adds `INBOX` and `Fini/Notification` and removes `Fini/Screened Out` on their mail in Gmail, lists it in Other › Notifications, and sends their next message to Notifications; `U` puts the block and the Gmail labels back.
- **REQ-TRI-49** The Screener's Allowed tab lists the senders allowed so far, one row each with name, address and lane, and carries no count; the cursor row offers Move to each other lane and Block, and a move sends the sender's inbox mail and later mail to the new lane (D171).
  Acceptance: After allowing a sender to Inbox, Allowed lists "Name <address>" with the lane Inbox and no count on the tab; `P` on that row moves their mail to Other › Notifications with an undoable toast, and `N` blocks them, after which their mail is listed under Blocked and not in Allowed.
- **REQ-TRI-50** A message that Fini has and cannot sort is listed with what its row says: in Important, marked possibly critical, with no `Fini/<class>` label here or in Gmail. A blocked address, the Screener for a first-time sender and a class the user chose for the thread hold for it. The details panel says "Shown in Important · Fini couldn't sort this message". It is announced once. Each launch tries again; when it works, the message gets its class and its lane with no second banner, and stays in the Screener if it waits there, unless stages 1 to 5 recognise it, it is Critical or its sender is allowed. Nothing about this is saved. A message that only has no class stays under Notifications (D220).
  Acceptance: With messages that cannot be read or sorted among 60 others, all 60 and these are listed, also after a relaunch; Gmail gets no class for the first, `Fini/Screener` for a first-time sender's with the Screener on, and `Fini/Screened Out` without `INBOX` for a blocked address's. A Local-only account keeps its saved labels through all of it. With 80 archived messages that have no class, a launch asks for no source.

- **REQ-TRI-51** Label… opens a list of the labels the account has in Gmail, by the alphabet, without Gmail's own and without Fini's; typing narrows it. Over several accounts it holds the labels that all of them have, by exact name. A label that all the selected threads have shows a check mark, one that some have a dash. Choosing a label puts it on all of them, or takes it off when it had the check mark. The mail stays in its view. It is one action for the toast, Undo and the queue. The list shows what Fini last read and asks Gmail for the labels when it opens. Fini makes no label but its own: a label that is gone from Gmail when the change goes out is refused (REQ-TRI-24), and to take off a label that is gone is no failure (D229). What is in Trash or Spam counts as in D249: it gets no label and gives no check mark, and a label comes off it with the others. On a search result that is not on this Mac the choice waits for the mail (D240).
  Acceptance: Select three threads of which one has "Receipts", press `L` and choose it: Gmail shows it on all three; `U` leaves it on the one. Go offline, label a thread, delete the label in Gmail on the web and go online: the thread has no label, a banner says that Label could not be applied, and Gmail has no new label.
- **REQ-TRI-52** Move to… opens the list of REQ-TRI-51 without its marks. Choosing a label puts it on all the selected threads and takes them out of the inbox, in one change for Gmail, the toast, Undo and the queue. It takes them out also when Settings says that Done keeps mail in the inbox. A thread that has the label already leaves the inbox; one that is not in the inbox gets the label and stays where it is. When Gmail refuses the change, the label comes off and the thread is back in the inbox (REQ-TRI-24). A label that is gone from Gmail is refused, never made (D230). A message in Trash or Spam gets no label and leaves the inbox with the others (D249).
  Acceptance: Select two threads in the inbox, press `V` and choose "Receipts": both leave the inbox and Gmail shows them under Receipts, not in the Inbox; one `U` brings both back without the label. Go offline, move a thread, delete the label in Gmail on the web and go online: the thread is in the inbox without the label, and a banner says that Move could not be applied.

- **REQ-TRI-47** Each account has a "Store Fini state on this account" setting (On this account / Local only), defaulting to Local only for client Workspaces the user does not administer; under Local only, Fini writes no `Fini/*` label and no `fini/state` message to that account and keeps class, Screener, snooze and mute state locally. On every account, Screener decisions, "Always for this sender", classes the user gave a thread and snooze times survive a quit or a crash: they are in Fini's store before the next key is handled, and are back before the account's mail loads (D187). Not built yet: the setting and the `fini/state` message. Today this state is only on this Mac, and the account's Ownership, also when it is changed later in Settings, decides where the labels go. When that changes, the labels go along (D207). **Local only → On this account:** the labels saved on this Mac are handed to the account once, in place of older Fini labels it has, and are then dropped here. Where a record is left from an earlier change, the account's own labels win; if it has none, only the class and the marks that Fini's saved decisions still confirm are handed over, never a mute. **On this account → Local only:** nothing more with a Fini label is sent, not even from a change that already waited or by Undo: that label is kept on this Mac, and the rest of the change is sent as usual. The Fini labels already at the account stay there, and what is saved on this Mac counts over them.
  Acceptance: Adding a fixture client Workspace account not marked as administered shows the setting as Local only; after classifying, screening, snoozing and muting on that account, `labels.list` returns no `Fini/` label and no message carries a `fini/state` label, and the triage state survives an app restart.

## References

- **Superhuman:** Split Inbox, Important/Other, `E` to mark done (archive), star as the importance signal, undo toast, snooze presets. Its key conventions are an input to `09-keyboard-commands.md`.
- **HEY:** the Screener (Yes/No on first-time senders, choice of destination on Yes), Imbox / The Feed / Paper Trail as the model for Important / Marketing / Notifications. help.hey.com/article/722-the-screener; help.hey.com/article/759-imbox.
- **Gmail keyboard shortcuts:** go-to sequences, next/previous, mark unread, compose on `C`; the collision list for 09. support.google.com/mail/answer/6594.
- **Gmail API:** labels and system categories (`CATEGORY_UPDATES`, `CATEGORY_PROMOTIONS`, `CATEGORY_SOCIAL`, `CATEGORY_FORUMS`), `UNREAD`, `threads.modify`, `messages.batchModify`, `labelListVisibility`. developers.google.com/gmail/api/guides/labels.
- **Mimestream:** label-faithful Gmail behaviour, so actions in Fini look identical in Gmail web.
- **Spark:** Smart Inbox grouping of people, notifications and newsletters; pinned items.
- **Linear:** footer key hints, toast-with-undo, the feel of instant optimistic updates.
- **RFCs:** RFC 2919 (List-Id), RFC 2369 and RFC 8058 (List-Unsubscribe), RFC 3834 (Auto-Submitted).
