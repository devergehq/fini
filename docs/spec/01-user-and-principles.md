# 01 — User and principles (USR)

Status: revised after review 1, 2026-12-10. Sources: `docs/GOAL-BRIEF.md`, `docs/VISION.md`.

This file defines who Fini is for, what his mail actually is, and the principles every other spec file must obey. When another file conflicts with a principle here, this file wins, and the conflict is recorded in `docs/spec/decisions.md`.

## Context

### The person

Patrick is a developer. He builds Rust and GPUI desktop apps (Allele, The Long Burn), works in AI engineering, and runs Deverge Consulting with several client engagements. He used Superhuman for years and judges every mail client against it.

He holds several mail identities at once:

| Identity | Provider | Notes |
|---|---|---|
| Personal | Gmail | Long history, many newsletters and receipts |
| Deverge | Google Workspace he administers | Money, contracts, tax, client billing |
| Client accounts | Client Google Workspaces (some clients use Microsoft 365) | Owned by the client; he does not administer them; written consent and the client admin's trust of his BYO OAuth client are needed. Microsoft 365 client mail is not in the unified inbox at MVP (see Limitations) |

### What his mail actually is

Most of his mail is machine mail, not conversation. Conversations happen in chat apps. Mail sorts into four classes, and these four classes are the backbone of the whole product:

| # | Class | Examples | What the client must do |
|---|---|---|---|
| 1 | **Critical** | Contract to sign, legal notice, money owed or due (overdue invoice, ATO/BAS, payment failed), account security (new sign-in, password reset, 2FA change) | Make it impossible to miss |
| 2 | **Important notification** | GitHub review requested of him, failed production deploy, an invoice received, a direct message from a person he works with | Surface it in the main view, ahead of noise |
| 3 | **Unimportant notification** | CI passed, bot comments, social notifications, product updates, "your weekly summary" | Effortless to ignore, still viewable |
| 4 | **Marketing and announcements** | Newsletters, promotions, launch announcements, event invitations from vendors | Effortless to ignore and clear in bulk, still viewable |

Person-to-person mail from someone he has screened in falls into class 2 unless a rule says otherwise. Classes 1 and 2 together are the "Important" view the Superhuman split made familiar; classes 3 and 4 are "Other".

### What existing clients got right and wrong

- **Superhuman, right:** speed, keyboard for everything, Split Inbox and the Important split, `E` to mark done, star as the importance signal, a calm professional UI, good settings.
- **Superhuman, wrong:** no unified inbox across accounts; about A$60 a month.
- **Gmail web:** web-only and poor at several accounts at once.
- **Apple Mail:** does not use Gmail signatures; pre-AI; mouse-first.
- **Outlook:** pre-AI; heavy.
- **Every client:** hides message metadata (headers, SPF/DKIM/DMARC results, the Received chain).

### Jobs to be done

1. "Show me, across every account, the few things that need me today, and let me clear them by keyboard in minutes."
2. "Never let a contract, an overdue invoice or a security alert get buried under CI mail."
3. "Let my agent read and sort mail all day, and draft replies, while I keep the only hand on Send."
4. "When a message looks odd, show me exactly where it came from."
5. "Let me add a new account (Google first, then Microsoft, then anything IMAP) without fighting it."

### Non-goals

Fini is not a chat app, a calendar editor, a CRM, a shared team inbox, a mobile app (the Gmail mobile app is the mobile client) or a mail server. It does not train or host a model. It shows your calendars and answers invites, read-only (D178): it never creates or edits an event.

## Design principles

Each principle below is restated as a testable requirement in the Requirements section.

1. **One inbox for every account.** Accounts are a filter, not a place you navigate to.
2. **Critical is unmissable; noise is ignorable; nothing is hidden for good.** Classification changes where mail appears, never whether it can be found.
3. **The server is the source of truth.** Every triage state is a provider-side change (a Gmail label change for Google), so the phone and the web agree with Fini. Fini keeps no triage state that exists only on one machine, except where a provider cannot hold it, and then the spec says so.
4. **Keyboard first, mouse possible.** Every action has a key; the footer always shows the keys for the current context.
5. **Fast is a feature.** Triage actions feel instant; the UI never waits on the network to reflect what the user just did. Launch, opening a thread, the command palette and search each have a numeric budget (REQ-USR-08, REQ-USR-26 to REQ-USR-28).
6. **Calm, not empty.** One accent colour, dense where data is dense, no decoration, no gamification.
7. **AI-forward, not AI-dependent.** A deterministic rules layer does the whole job without any model. Agents attach through MCP; no cloud AI service is required or bundled.
8. **Agents draft, humans send.** There is no code path through which an agent sends, forwards or deletes mail, or changes filters, forwarding addresses, delegates or settings. A send the human scheduled (send-later, or the undo-send delay) is a human action, because the human pressed Send.
9. **Show the truth.** Headers, authentication results and raw source are one keystroke away. Classification always explains itself.
10. **Fail visibly.** Sync state and auth state are always visible per account; a dead token is a one-key re-auth prompt, never a silent stall.
11. **Native on macOS, portable to Windows.** Native menus, shortcuts and conventions; platform services sit behind traits so a Windows build stays possible.
12. **A complete mail client, not a triage toy.** Every normal mail function works in Fini: viewing, compose, reply, reply-all, forward, drafts, signatures (including the account's Gmail signature, which Apple Mail ignores), send and undo-send, light and dark mode, very good attachment handling, and connecting non-Google accounts without friction. Patrick must never need to open Gmail web to finish a mail task (REQ-USR-21 to REQ-USR-25).

## Design decisions

| Decision | Chosen | Rejected options and why |
|---|---|---|
| Organising axis | Four mail classes (critical, important notification, unimportant notification, marketing) | Superhuman-style unlimited custom splits only: too much setup and no guarantee for critical mail. Gmail tabs (Primary, Social, Promotions, Updates, Forums): Google's buckets separate by sender type, not by urgency, so a security alert and CI noise share Updates. HEY Imbox/Feed/Paper Trail: close, but has no "critical" tier and needs a decision on every sender before anything works |
| Account model | Unified first, per-account as a filter | Account switcher (Superhuman, Gmail): the exact gap this product exists to close |
| Where triage state lives | Provider labels/folders | Local database only: the phone and the web would disagree, and the state would die with the machine |
| AI dependency | Optional, via MCP, rules layer complete without it | Built-in cloud model: costs money, sends mail to a third party, and ties the product to one vendor. Built-in local model: large download, hardware dependent, and still only one agent |
| Send authority | Human only | Agent send with confirmation: one prompt-injected email plus one careless keypress is too large a risk for the convenience |
| Pricing posture | Personal tool first; BYO OAuth client | Shipped shared OAuth client: triggers Google restricted-scope verification and a CASA assessment before anyone can use it |

## Limitations and how they are overcome

| Limitation | Effect | How Fini overcomes it |
|---|---|---|
| Classification without a model will misfile some mail | A critical message could land in a noise class or the Screener | Authenticated critical detectors outrank broad user rules and are tuned for recall; a keyword scan marks "possibly critical" items in the Screener and every non-critical class, shown as a count line in the Critical band header that one key opens and counted in the Dock badge (`03-inbox-triage.md`, REQ-TRI-38 to REQ-TRI-41); the Reclassify command teaches the sender; the reason for every class is visible |
| Server-side state cannot express every feature (Gmail has no public snooze or mute in its API) | Some features need Fini's own labels plus local timers | Fini-owned labels under `Fini/` carry the state to the server; anything local is listed explicitly in the owning spec file |
| One person's taste is the spec | The product may suit few others | Every opinionated default is a setting with the default named in `12-settings.md` |
| Agents can be manipulated by the mail they read | An agent could be told to bury a critical message | Agents cannot override a user rule or a critical detector, cannot send, and every agent write is audited and reversible (see `03-inbox-triage.md`, `08-agents-mcp.md`) |
| macOS first | Windows users wait | Platform services behind traits from day one (`14-platform-architecture.md`) |
| Gmail-only providers at MVP (VISION decision) | Client mail hosted on Microsoft 365 is not in the unified inbox at MVP, so one of Patrick's identities is outside Fini at first | The provider tiers in `02-accounts-providers.md` put Microsoft 365 via Graph in the next tier; until then that client's mail is read in the client's own web mail (Outlook on the web), and REQ-USR-19 is tested with a Google Workspace client |
| A client admin may refuse to trust the BYO OAuth client or to give written consent | That client's account cannot be connected at all, or only with consent missing | Fini never works around a client's policy. The account stays in the client's web mail; if trust is granted without written consent, the account is added but excluded from agents and remote models (D4). REQ-USR-19 names a client account whose admin has granted both |
| Fini writes state into client-owned mailboxes | `Fini/*` labels are visible to a client's admin and fall under the client's retention | "Store Fini state on this account" is Local only by default for client Workspaces (`03-inbox-triage.md`, REQ-TRI-47), a stated local-state exception to REQ-USR-05 |

## Requirements

- **REQ-USR-01** Fini treats the four mail classes (critical, important notification, unimportant notification, marketing) as the primary way the inbox is organised, and every message in the inbox has exactly one class at any time.
  Acceptance: For a test mailbox of 200 mixed messages, every inbox message shows exactly one class marker, and the four class counts add up to the inbox total.
- **REQ-USR-02** Fini presents mail from every connected account in one unified inbox by default, with each row marked by its account.
  Acceptance: With three accounts connected, a fresh launch opens to a single list containing messages from all three, each row showing its account's colour, with the account's name in the marker's tooltip.
- **REQ-USR-03** Critical mail cannot be missed: it is shown ahead of all other mail in the unified inbox and stays there until the user acts on it.
  Acceptance: A critical message received while 300 other messages are in the inbox appears in the top band of the unified inbox without scrolling, and remains there after app restart until marked done, snoozed or reclassified.
- **REQ-USR-04** Classification never makes a message unreachable: every message in every class is viewable in its view, in All Mail and through search.
  Acceptance: A message classified as marketing is listed in the Marketing view and returned by a search for its subject; no class causes deletion, trashing or spam-marking.
- **REQ-USR-05** Every triage state Fini shows is stored on the provider (Gmail labels for Google accounts), except states explicitly listed as local in the owning spec file.
  Acceptance: After marking done, starring and reclassifying messages in Fini, the Gmail web UI shows the same INBOX, STARRED and `Fini/` labels within one sync interval (60 seconds).
- **REQ-USR-06** Every user action in Fini can be performed from the keyboard without a pointing device.
  Acceptance: A scripted run of the full triage, read, reply, compose, search and settings flows completes using only key events, with no mouse events recorded.
- **REQ-USR-07** The window footer always shows the keys available in the current context.
  Acceptance: Moving focus between list, reader, composer and Screener changes the footer hints to that context's keys in every case, and the footer is never empty while the main window is shown.
- **REQ-USR-08** Triage actions reflect in the UI before the network round trip completes.
  Acceptance: With 500 ms of artificial network latency, running the Done command (key: see 09-keyboard-commands.md) removes the row and selects the next one within one frame (16.7 ms at 60 Hz), measured by the frame profiler.
- **REQ-USR-09** Fini performs complete triage and classification with no AI model or agent connected.
  Acceptance: With MCP disabled and no network access other than the mail provider, a new message is classified into one of the four classes and can be triaged with all triage keys.
- **REQ-USR-10** Fini requires no cloud AI service, ships no model, and sends no mail content to any service other than the user's own mail providers unless the user connects an agent; it fetches no sender avatars, Gravatar images, BIMI logos or favicons, and shows sender initials in the account colour instead. Two kinds of traffic that name a sender are allowed, and no others: (c) DNS TXT lookups for DKIM keys and DMARC records of sender domains, made for local authentication (REQ-SEC-14, REQ-RDR-20) through the system resolver, and (d) requests to sender hosts for remote content that the user explicitly allowed (REQ-SEC-09). Fini also downloads the images of the user's own signatures, once each (e) (D183); that names no sender. The class letters are REQ-SEC-27's. The DKIM/DMARC lookups are made when a message is synced, not when it is opened, so their timing does not tell the sender's DNS servers that the message is being read. Local re-verification is always on (15 Limitations).
  Acceptance: With remote images left blocked (the default), no link clicked, no agent registered and only Google accounts connected, a network capture over one hour of reading, triaging, searching and replying, with mail arriving, shows connections only to `gmail.googleapis.com`, `oauth2.googleapis.com`, `accounts.google.com`, `www.googleapis.com`, the update hosts fixed by D38 and D156 (`api.github.com`, which serves the release list, `github.com`, and GitHub's release-asset CDN hosts `objects.githubusercontent.com` and `release-assets.githubusercontent.com`), and DNS TXT queries to the system resolver for `<selector>._domainkey.<sender domain>` and `_dmarc.<sender domain>` (REQ-SEC-27(c)); every such TXT query is timestamped within the sync of the message it verifies, and none is made when a message is opened. No connection goes to `gravatar.com`, any BIMI logo URL, or any sender host other than through those DNS lookups. Allowing remote content for one sender and opening one of their messages then adds requests only to that message's remote-content hosts (REQ-SEC-27(d)). A signature in Settings with a remote image adds one request to that image's host (REQ-SEC-27(e)). The same capture passes REQ-SEC-27's network test, and the metadata panel of a synced message shows the local DKIM and DMARC result beside the provider's (REQ-SEC-14, REQ-RDR-20).
- **REQ-USR-11** No agent or MCP client can send, forward or delete mail, or create or modify filters, forwarding addresses, delegates or settings; only a human action in the UI sends, and a send the human scheduled (send-later or the undo-send delay) counts as a human action because the human pressed Send.
  Acceptance: The MCP tool list contains no send, forward, delete, filter, forwarding, settings or delegate tool; a code audit finds the send path reachable only from the composer's Send command and the send-later and undo-send queues it fills; Google's `tokeninfo` for the token used by every MCP-originated provider call shows no `gmail.settings.basic` or `gmail.settings.sharing` scope, and the MCP-reachable core API has no method that writes any `users.settings.*` resource.
- **REQ-USR-12** Every classification shows the reason it was made (the rule, sender memory, header heuristic or agent that decided it).
  Acceptance: Opening the metadata panel on any classified message shows a "Classified as" line naming the deciding source, for example "Rule: GitHub review requested" or "Agent: Bob".
- **REQ-USR-13** Message metadata (headers, SPF/DKIM/DMARC results, the Received chain, Message-ID and provider labels) is one keystroke from any message.
  Acceptance: Running the Show metadata command (key: see 09-keyboard-commands.md) on a selected message opens the metadata panel showing at least these five items without further clicks.
- **REQ-USR-14** Each account always shows its sync state and auth state, and an expired or revoked token shows as a re-auth prompt that one key completes.
  Acceptance: Revoking an account's token from Google security settings causes that account to show an "auth needed" state within one sync interval, and pressing the shown key opens the OAuth flow.
- **REQ-USR-15** The interface uses one accent colour, shows no decorative illustration in working views, and shows no achievement badges, streaks, scores or celebration animations; count indicators (sidebar counts, the Dock badge) are allowed.
  Acceptance: A design review of every frame in the design manifest finds one accent hue in use and no achievement badges, streaks, scores or celebration animations; sidebar counts and the Dock badge count (REQ-TRI-28, REQ-TRI-29) are present and do not fail the review.
- **REQ-USR-16** Fini follows macOS conventions for menus, standard shortcuts, window behaviour and system integration on macOS.
  Acceptance: Every standard Edit and Window menu item and shortcut from the Apple Human Interface Guidelines is present and works, as checked against `11-menus.md`.
- **REQ-USR-17** Platform services (credential storage, notifications, menus, default mail handler, dock or taskbar badge) are reached only through platform-abstraction traits, so a Windows build remains possible.
  Acceptance: `cargo check --workspace --target x86_64-pc-windows-msvc` passes with a stub Windows implementation of each platform trait (credential store, notifications, menus, mailto handler, badge), and `cargo tree --target x86_64-pc-windows-msvc` contains none of `objc`, `objc2`, `cocoa`, `core-foundation`, `security-framework` or any other macOS-only crate, while among first-party crates only `fini-platform` declares one (third-party crates such as GPUI gate their own macOS dependencies by target; D124).
- **REQ-USR-18** Every opinionated default (classes, Screener, split views, auto-done rules, image blocking) can be changed in Settings.
  Acceptance: Each default named in this file has a corresponding control listed in `12-settings.md` with its default value.
- **REQ-USR-19** Fini is usable as a daily client for Patrick's three account types (personal Gmail, an administered Workspace and a client Workspace) at MVP.
  Acceptance: Patrick uses Fini as his only desktop mail client for five consecutive working days with his personal Gmail, the Deverge Workspace and the client Google Workspace account labelled "Client A" in Settings › Accounts connected, where Client A is a Google Workspace client whose admin has marked the BYO OAuth client Trusted and given written consent (D4); the test record names that client, and he records no blocking defect.
- **REQ-USR-20** Fini states its non-goals in the product: it offers no chat, CRM or shared-inbox features and no way to create, edit, move or delete a calendar event (its calendar is read-only, D178), and the Help menu links to the Gmail mobile app as the mobile companion.
  Acceptance: The command palette has no chat, assignment, new-event or edit-event commands, the Calendar view offers no create or edit control and does not accept a drag on its day grid, and the Help menu contains a "Use Fini with your phone" item explaining the Gmail app pairing.
- **REQ-USR-21** Fini is a complete mail client: it can view any message and thread, including HTML mail, in every connected account.
  Acceptance: `04-reading-rendering.md` contains at least one REQ-RDR requirement for viewing threads and HTML mail, and every function listed in the GOAL-BRIEF must-haves has at least one REQ in its owning file (checked across 02, 04, 05, 06 and 13).
- **REQ-USR-22** Fini composes new mail, replies, replies to all, forwards, keeps drafts synced with the provider, appends each send-as alias's signature, held by Fini as HTML (logo included) and seeded from the account's Gmail signature (D174, D175), and sends with an undo-send delay.
  Acceptance: `05-compose.md` contains at least one REQ-CMP requirement each for compose, reply, reply-all, forward, drafts, signatures taken from Gmail's `users.settings.sendAs`, send, and undo-send.
- **REQ-USR-23** Fini offers light and dark mode, following the macOS appearance by default.
  Acceptance: `13-appearance.md` contains REQ-APP requirements defining both themes as tokens with contrast checks, and the design manifest lists light and dark frames of the main window.
- **REQ-USR-24** Fini handles attachments very well: preview, inline images, drag in and out, save all, large files and attachment search.
  Acceptance: `06-attachments.md` contains at least one REQ-ATT requirement for each of preview, inline images, drag in, drag out, save all, large files and attachment search.
- **REQ-USR-25** Connecting an account, Google or otherwise, takes no more than the provider's own sign-in and consent screens plus one Fini confirmation, and non-Google providers are tiered and stated honestly.
  Acceptance: `02-accounts-providers.md` contains REQ-PRV requirements for the Google add-account flow, the Microsoft 365 and IMAP tiers with their MVP or later status, and an add-account flow with at most one Fini screen after provider consent.
- **REQ-USR-26** Cold launch to an interactive unified inbox takes at most 1.0 second.
  Acceptance: On an Apple-silicon Mac with three accounts and 50,000 cached messages, the time from process start to the first frame in which the unified list accepts the Next thread command is at most 1.0 second at the 95th percentile over 20 launches; owned by `14-platform-architecture.md`.
- **REQ-USR-27** Opening a selected thread shows its content within 100 ms when the thread is cached locally.
  Acceptance: On the same 50,000-message mailbox, running Open thread on 100 random cached threads renders the first message body within 100 ms at the 95th percentile; owned by `04-reading-rendering.md`.
- **REQ-USR-28** The command palette opens and accepts typing within 50 ms, and search shows first results within 200 ms from the local cache and within 1.5 seconds from the provider.
  Acceptance: On the same 50,000-message mailbox, the palette's first frame with a focused input appears within 50 ms of the key event at the 95th percentile (owned by `09-keyboard-commands.md`); a search for a sender's name shows first local results within 200 ms and first server results within 1.5 seconds at 100 ms network round trip, at the 95th percentile (owned by `07-search.md`).

## References

- **Superhuman:** Split Inbox and Important/Other, `E` for done, keyboard-first triage, command palette, calm professional UI.
- **HEY (Basecamp):** Imbox, The Feed and Paper Trail as separate destinations by kind of mail; the Screener for first-time senders. See help.hey.com, "The Screener" and "Imbox".
- **Mimestream:** native macOS Gmail client; reference for menus, settings and label-faithful Gmail behaviour.
- **Spark (Readdle):** Smart Inbox grouping of people, notifications and newsletters.
- **Apple Mail:** menu bar conventions and macOS integration.
- **Linear:** keyboard and command-palette feel; footer key hints.
- **Gmail:** labels as the state model; system categories (`CATEGORY_UPDATES`, `CATEGORY_PROMOTIONS`, `CATEGORY_SOCIAL`) as classification inputs. See developers.google.com/gmail/api/guides/labels.
