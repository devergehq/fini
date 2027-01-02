# 16 — Roadmap (MAP)

Owner of: milestones, the week-one spikes and their kill or pivot criteria, the order of work, and the assignment of every requirement in `docs/spec/` to exactly one milestone or to Later.

## Context

Fini's spec is 15 area files and a little over 440 requirements. This file decides **when** each of them ships. It does not restate what they mean.

Three facts drive the plan.

1. **The riskiest pieces are not features but foundations.** HTML rendering inside GPUI, OAuth that survives in production mode without Google verification, a local search index inside the encrypted store that is fast enough and cheap enough to wipe, Quick Look and drag-out from a GPUI window, and a never-send guarantee that holds in the crate graph. If any of these fails, large parts of the spec change shape. So they are settled first, in week one (M0), before feature work commits to them.
2. **Fini only proves itself as a daily driver.** VISION's test is that Patrick stops paying for Superhuman. Superhuman serves all of his Google mail: personal Gmail, the Deverge Workspace and client Workspaces. So M1 is multi-account Google with the unified inbox (D49), and its exit criterion is the switch itself, not a feature count.
3. **Google first, and nothing else may delay it** (`02-accounts-providers.md`, "The honest call on generic"). Agents and the local index come next (M2), because both depend on the store, sync and triage model being right. Microsoft Graph and IMAP (M3) and Windows (M4) are additive.

The order is M0 → M1 → M2, then M3 and M4, which can run in parallel once M2 is done.

### How a requirement is assigned

The coverage script at the end of this file applies these rules to every REQ id, top to bottom, and the first rule that matches decides the milestone (D111). No rule refers to a milestone's own exit test, so no rule is circular. "Acceptance" means the requirement's `Acceptance:` line; "text" means the requirement's own line and any sub-bullets.

1. **Override.** The id has a row in the override table below. Each row names the decisions row that justifies it.
2. **Spike.** The id is listed in the "Proves" cell of a spike in M0 → **M0**.
3. **Later.** The text carries a Later marker (`(Milestone: Later`, `(Later milestone`, `(Later)`) that does not name the local index, or the id is listed in the Later table → **Later**.
4. **Windows.** The acceptance runs on Windows (`on Windows`, `Windows 11`, `pc-windows`, `Credential Manager`), or the text starts "On Windows" → **M4**.
5. **Other provider.** The acceptance names Graph (as a whole word, as in "Microsoft Graph", so the accent name Graphite does not match), Microsoft, AADSTS, IMAP, JMAP, Dovecot, Outlook, M365 or `PERMANENTFLAGS` → **M3**. A cross-provider requirement therefore counts when its last provider can pass, and its Google half is recorded in M1 (see "Google-half evidence").
6. **Local index or attachment library.** The text or acceptance names the local index, the search index, FTS, offline search, the attachment library or `fini-extract`, or runs with the network disabled, and does not say it runs with no local index → **M2**. The "Later local-index milestone" that `06-attachments.md` and `07-search.md` name is M2 (D110).
7. **Agent or MCP.** The id is a REQ-AGT id, or the acceptance needs an MCP client or the inbox agent (an MCP tool name, a `-320xx` error code, `bob`, Agent Drafts, a remote model endpoint, the stdio relay), unless it says MCP is disabled or off → **M2**.
8. **Everything else → M1.**

Where an acceptance line says "per provider" or "on each provider", it means the providers shipped by that milestone. JMAP (Tier 3b) is in Later, and its case is re-run when it ships (D102).

**Later** is an explicit bucket, not a backlog. Each item in it names the trigger that brings it back (see "Later").

**Override table.** Moving an id against the rules needs a row here and a decisions row. The script refuses a row whose reason names no existing decisions row.

<!-- overrides:begin -->
| REQ id | Milestone | Reason |
|---|---|---|
| REQ-USR-17 | M1 | A compile-only Windows check of the non-UI crates, run on macOS from the first pull request (D106, D131) |
| REQ-USR-25 | M1 | Its acceptance checks the content of `02-accounts-providers.md`, not a Microsoft or IMAP connection (D111) |
| REQ-AGT-23 | M1 | The deterministic rules engine ships in M1 because classification must work with no model or agent (REQ-USR-09, D113) |
| REQ-AGT-24 | M1 | The shipped detector and notification packs are part of the M1 rules engine (D113) |
| REQ-AGT-25 | M1 | Rule dry-run is part of the M1 rules engine and needs no MCP client (D113) |
| REQ-APP-07 | M1 | The accent sets and "Follow system accent" mapping are appearance settings with no provider content; rule 5 matched only the accent name Graphite (D92) |
| REQ-KEY-31 | M2 | Agents and MCP belong to M2 (D49), and a pause cannot work before an agent can connect (D190) |
<!-- overrides:end -->

The tables in "Milestone requirement tables" are **regenerated by the coverage script** from these rules. Other spec files are still being revised, so the tables hold the REQ ids present when the script last ran. Run the script after any spec change: in check mode it prints `PROPOSED <id> <milestone> rule=<rule>` for each id not yet in a table, and `--write` places it there and prints `PLACED`.

### Milestone evidence files

Each milestone records its evidence in `docs/milestones/<M>.md` (`M0.md` to `M4.md`). The script reads only **evidence lines**, which have exactly this form:

```
- <REQ id> | <kind> | <evidence>
```

`<kind>` is `pass` (the requirement's whole acceptance line passed), `google-half` or `macos-half` (both only in `M1.md`, see below). `<evidence>` is not empty: a test name, a CI run URL, or a repository path to the recorded output. For example, `- REQ-TRI-04 | pass | cargo test -p fini-triage tri_04_done_removes_inbox`. Any other line is free text and is ignored. A milestone is complete only when the set of ids on its `pass` lines equals the set of ids its table holds (REQ-MAP-08).

### Google-half evidence

Some requirements are counted in M2 or M3 but have a Google case that Patrick relies on from M1: Done and Star as Gmail labels, secrets in the Keychain, no access token on disk, the trusted `Authentication-Results` header, the Gmail download restart. Before the M1 dogfood starts, `M1.md` holds a `google-half` evidence line for each of them, giving the test that ran their acceptance with only the Google accounts (D112).

The set is whatever `--google-half` prints: ids the tables put in M2 or M3 whose acceptance names Gmail, Google, `mx.google.com`, a per-provider run, the Keychain, or an access or refresh token. Two kinds are left out, because M1 has nothing to test them against: ids placed by the local-index rule, and agent-rule ids whose only such mention is Gmail or a provider run (their Gmail check reads the result of an MCP call). REQ-MAP-15 checks that the ids on `google-half` lines equal that set.

### macOS-half evidence

Rule 4 counts a requirement in M4 as soon as its acceptance runs on Windows, even when the requirement is a macOS behaviour that ships in M1 and only adds a Windows case, such as REQ-WIN-21's `Ctrl-Tab` pane focus ("on Windows, `F6` does the same"), REQ-MNU-15's palette shortcut on macOS, or REQ-KEY-02's default keymap, whose fixture test lives in `fini-app` and so does not run in the REQ-PLT-02 Windows job. Before the M1 dogfood starts, `M1.md` holds a `macos-half` evidence line for each of them, giving the test that ran their acceptance's macOS case (D118).

The set is whatever `--macos-half` prints: ids the rules place by rule 4 (Windows) whose requirement text does not begin "On Windows". A requirement that begins "On Windows" has no macOS case and is left out. A future acceptance that adds "(on Windows, X does the same)" to a macOS requirement joins the set by itself. REQ-MAP-15 checks that the ids on `macos-half` lines equal that set.

## Milestones at a glance

| Milestone | Goal | Exit criterion (short form) | Depends on | Requirements |
|---|---|---|---|---|
| M0 | Week-one spikes: kill or confirm the five foundations | Five spike reports in `docs/spikes/`, each with a verdict of pass or pivot | none | 8 |
| M1 | Daily driver for every Google account, with the unified inbox | Patrick uses only Fini for all his Google accounts for 10 consecutive working days and cancels Superhuman | M0 | 353 |
| M2 | Agents, MCP and the local index | An external MCP agent works the inbox for 5 working days with no way to send; offline search answers from the local index | M1 | 94 |
| M3 | Microsoft and IMAP tiers | An Outlook.com or Microsoft 365 account and an iCloud IMAP account triaged for 5 working days, with the no-data-loss check passing | M2 | 24 |
| M4 | Windows | A signed Windows 11 build used as the daily driver for 3 working days | M2 (M3 optional) | 6 |
| Later | Deliberately deferred | Each item has its own trigger | named per item | 7 |

M1 holds most of the spec. That is honest: VISION's MVP list (multi-account first), plus the four-class classifier, the Screener, mute and snooze that D13 promoted, is what Superhuman-grade daily use takes. Everything that needs an MCP client, the inbox agent or the local index waits for M2.

## M0 — week-one spikes

**Exit criterion.** `docs/spikes/` holds five reports: `html-rendering.md`, `attachments-platform.md`, `fts5-sqlcipher.md`, `oauth-production.md` and `never-send-graph.md`. Each ends with `Verdict: pass` or `Verdict: pivot — <decision row>`, and every pivot has its decisions row. Every M0 requirement passes and has a `pass` line in `docs/milestones/M0.md`. The time box is five working days, plus the wait for the OAuth day-8 refresh, so M0 closes on working day 9 at the latest (D107).

The spike code is not thrown away. Each spike's harness either becomes the first version of its crate or stays in the repo as a regression harness.

| # | Spike | Question | Method | Pass bar | Proves |
|---|---|---|---|---|---|
| S1 | GPUI HTML rendering: Blitz vs WKWebView | Can Fini draw real HTML mail in the reader without breaking overlays, keys or fidelity? | `04-reading-rendering.md` "Week-one spike plan": 20-message corpus, `spike-blitz` and `spike-webview` harnesses, blind scoring against Apple Mail | Decision rule of `04`: Blitz if fidelity ≥ 34/40 with no 0 on the invoice, security alert, contract or GitHub mail; else WebView if overlay and key bars pass; else Option C | REQ-RDR-05 |
| S2 | Quick Look and drag-out | Can a GPUI window open the system Quick Look panel on a decrypted attachment, and act as a drag source to Finder for both cached and uncached files? | `fini-platform` prototype as `06` describes: responder-chain methods on GPUI's window class for `quick_look` on a file in the `0700` decrypt directory (REQ-SEC-07); a drag session started from GPUI's `NSView` with `NSFilePromiseProvider`, so uncached files download at drop time | `Space` opens Quick Look on PDF, PNG and DOCX within 300 ms; arrow keys step through; dragging a cached and a 20 MB uncached attachment to Finder writes both, each with `com.apple.quarantine` set; the report names the approach used for each (runtime methods or GPUI patch) | REQ-ATT-32 |
| S3 | FTS5 and trigram inside SQLCipher | Does the local index as D39 and D60 define it, SQLite FTS5 tables inside the SQLCipher store, meet the search budget at 500,000 messages, and what do the account wipe and `VACUUM` of REQ-SEC-29 cost at that size? | A SQLCipher 4 store with encryption on, 4 KB pages and WAL. An external-content FTS5 table with the `unicode61` tokenizer over subject, participants and body text, and an FTS5 `trigram` table over subject, participant names and addresses, and attachment file names (substring and `filename:` matches). A synthetic 500,000-message corpus with the size distribution of Patrick's mailbox. Replay 1,000 recorded queries, REQ-SRC-15's 200 typed queries among them, on `fini-bench-m1` (D86). Index 1,000 new messages. Wipe one 500,000-message account by REQ-SEC-29's steps, `VACUUM` included. Flip one byte in a page that belongs to an FTS table | p95 query time ≤ 50 ms with encryption on (REQ-SRC-15); indexing 1,000 new messages takes ≤ 2 s; the wipe plus `VACUUM` takes ≤ 120 s and uses temporary disk of at most 1.1× the store size; the FTS tables add at most 1.5× to the store size; the flipped byte fails SQLCipher's page HMAC, and Fini drops and rebuilds the FTS tables without a crash (REQ-SEC-38 as D39 aligns it) | REQ-SEC-38 |
| S4 | OAuth in production | Does a BYO Google Desktop client, published **In production** and left unverified, keep working past Testing mode's 7-day limit? | One External Cloud project (D41), loopback PKCE (REQ-PRV-04), refresh token in the Keychain only, a scheduled refresh on day 8 | The day-8 refresh succeeds; the refresh token appears only in the Keychain; the unverified-app screen is passable by the owner; the loopback listener behaves as REQ-SEC-35 states | REQ-PRV-04, REQ-SEC-35 |
| S5 | MCP never-send crate graph | Can the rule "no agent can send" be enforced by the compiler and the crate graph, not by review? | Workspace skeleton: `fini-core`, `fini-send`, `fini-mcp`, `fini-agent`, `fini-app`; the `HumanCaller` capability type (D32, 15 REQ-SEC-20); `trybuild` compile-fail tests; the `cargo tree` CI jobs of REQ-PLT-01 and REQ-PLT-24 | A test that names `HumanCaller` from `fini-mcp` fails to compile; a test calling a send method on a `dyn Provider` fails to compile; adding `fini-send` anywhere under `fini-mcp`'s or `fini-agent`'s dependency tree fails CI; `fini-app` still links both | REQ-AGT-10, REQ-PLT-01, REQ-PLT-24 |

S4 needs eight calendar days, so it starts on day 1 and runs in the background while S1, S2, S3 and S5 proceed.

## M1 — daily driver for every Google account

**Scope.** Every Google account Patrick uses, side by side (D49): personal Gmail, the Deverge Workspace, and each client Workspace whose admin has trusted the BYO client, all through one Google Desktop client (D41, REQ-PRV-32). The unified inbox with account colours, markers, positions and `⌘1`–`⌘9` (REQ-TRI-01 to REQ-TRI-03, REQ-USR-02, REQ-KEY-23), messages delivered to two accounts (REQ-PRV-22), From switching between accounts (REQ-CMP-13), and "Local only" Fini state for client Workspaces (REQ-TRI-47). Everything a Superhuman user expects: sync and re-auth, the four classes with the Critical band, the Screener, done, star, snooze, mute, undo, HTML reading with the chosen renderer, the metadata panel and raw source, full compose with Gmail signatures and undo-send, attachments (preview, drag in and out, save all, safety), provider search fanned out across accounts, the command palette and keymap, the macOS menu bar, settings, light and dark themes, notifications, Dock badge, mailto handler, login item, signed and notarised builds that update themselves (D156), and the offline store. The deterministic rules engine ships here, because classification must work with no model (REQ-USR-09, D113). No MCP server and no inbox agent run in M1.

**Exit criterion.** `docs/milestones/M1.md` holds a `pass` line for every M1 id a `google-half` line for every id that `--google-half` prints, and a `macos-half` line for every id that `--macos-half` prints (REQ-MAP-08, REQ-MAP-15). Patrick then uses Fini as his only desktop mail client for all his Google accounts (personal Gmail, the Deverge Workspace and the consenting client Workspace of REQ-USR-19) for 10 consecutive working days, logged in `docs/dogfood/m1.md`, and cancels his Superhuman subscription (REQ-MAP-11). REQ-USR-19's five-day window is any five consecutive days of those ten. The performance budgets (REQ-USR-26, REQ-PLT-19 to REQ-PLT-22) are measured on his own mailboxes, not on fixtures. If no client admin has consented by the end of M1 feature work, R10's pivot applies: the log states that client accounts stay in Gmail on the web, and Patrick still cancels Superhuman.

## M2 — agents, MCP and the local index

**Scope.** The whole MCP surface: transports, pairing, client tokens and scopes, events, writes with budgets, the global pause, the audit log and bulk revert, the Agent Drafts queue, untrusted-content fencing, the built-in inbox agent, remote model endpoints gated by consent (D4, D27), and summaries. Everything whose acceptance needs an MCP client, such as the menu bar extra's "Pause agents" toggle and the never-send check on `tools/list`. The local index as FTS5 tables inside the SQLCipher store (D39, D60, D110), offline search, thread-wide local matching, the attachment library and attachment text extraction in `fini-extract`, and the account wipe with FTS entries present (REQ-SEC-29).

**Exit criterion.** An external MCP client (a Claude Code skill or Bob) runs against the personal and Deverge accounts for five consecutive working days, classifying and drafting. The audit log shows every write, one bulk revert is exercised, and the never-send tests of S5 still pass. A client Workspace is reachable by agents only if its consent record allows it (D4). With the network off, search answers from the local index on Patrick's own mailboxes within REQ-SRC-15's budget. Every M2 id has a `pass` line in `docs/milestones/M2.md`.

## M3 — Microsoft and IMAP tiers

**Scope.** Tier 2, Microsoft 365 and Outlook.com over Graph: the Entra public client with its BYO override, delta sync, immutable IDs, admin-consent states, categories as labels, and KQL search translation. Tier 3a, generic IMAP/SMTP with app passwords: QRESYNC or CONDSTORE sync, JWZ threading, a Sent copy after submission, device-only labels where keywords are missing, and server-side state records. The cross-provider requirements whose Google half was recorded in M1 are counted here.

**Exit criterion.** An Outlook.com or Microsoft 365 account and an iCloud IMAP account are added beside the Google accounts and triaged for five consecutive working days with no data loss, as REQ-MAP-17 defines and checks it. The per-provider integration suites of REQ-PRV-20 and REQ-PRV-34 pass for Gmail, Graph and IMAP. Before any client's Microsoft 365 tenant is connected, the Entra registration has publisher verification (D40). Every M3 id has a `pass` line in `docs/milestones/M3.md`.

**No data loss, as a check (D116).** At the end of each of the five days, `fini-diag reconcile` (a developer tool built in M3, not shipped to users) writes one JSON record per connected account to `docs/dogfood/m3-reconcile.json`. Each record compares Fini's store with the provider's own answer and holds:

- `messages_mismatch`: folders or labels whose message count differs from the provider's (Gmail `labels.get` `messagesTotal`, Graph `mailFolders` `totalItemCount`, IMAP `STATUS MESSAGES`).
- `labels_mismatch`: label, category or keyword names present on one side only.
- `drafts_mismatch`: the difference between Fini's draft count and the provider's Drafts count.
- `outbox_lost`: outbox items that are neither delivered (found in the provider's Sent by `Message-ID`) nor still queued.

The check passes when the file holds a record for every account on each of five consecutive working days and every one of these fields is 0.

## M4 — Windows

**Scope.** A Windows 11 build of the shipped feature set: the GPUI-drawn title-bar menu, the `Cmd`→`Ctrl` keymap, Credential Manager chunking for long secrets, and `Zone.Identifier` on saved files. The Windows type-check (REQ-PLT-02) and the stub platform implementations (REQ-USR-17) have kept the non-UI crates compiling for Windows since M1 (D131 dropped the Windows CI job), so M4 is about real implementations and testing, not a port.

**Exit criterion.** A signed Windows installer is built in CI. Patrick uses Fini on Windows 11 as his only client for three working days with the M1 account set. Every M4 id passes on Windows 11 and has a `pass` line in `docs/milestones/M4.md`. HTML rendering is re-checked on 5 of the 20 S1 corpus messages. The question of moving to MSIX packaging (`14-platform-architecture.md`, limitations) is answered in `docs/spikes/windows-packaging.md`.

## Later

Later is a named bucket with a trigger per item, not a parking lot. An item moves into a milestone only through a decisions row.

| Item | Requirements | Why it waits | Trigger that brings it back |
|---|---|---|---|
| Send-later | REQ-CMP-32, REQ-CMP-33 | VISION lists it as Later. Gmail needs the `fini-sendd` login-item helper (D22, D33), which is a second process with its own threat surface | M2 has shipped and Patrick asks for scheduled sends on more than 3 days in a month |
| Calendar: invite cards and answers (Stage 3), then the read-only Calendar view, agenda first (Stage 4a) and Week and Month (Stage 4b), with invite notifications and meeting reminders | REQ-ATT-22, REQ-ATT-23, REQ-WIN-27 to REQ-WIN-35, REQ-SET-27, REQ-SET-28, REQ-PRV-31 | Patrick decided to build it (D178 to D180, 2026-12-22), designs first: answering is through Google Calendar with one extra consent per account, never a send path of Fini's own (D179) | Patrick approves the calendar frames; Stages 1 and 2 of the reading plan (cursor, attachments, selection) have shipped |
| JMAP (Fastmail, Tier 3b) | REQ-PRV-18 | `02` marks it "Later, opportunistic". No account of Patrick's uses it | M3 has shipped and one real user with a Fastmail account asks for it |
| Incremental Google scopes for optional features | REQ-PRV-31 | `gmail.settings.basic` for filter mirroring is deferred by D7; `calendar.events` arrives with the calendar row above (D179) | A feature that needs an extra scope is accepted into a milestone, as the calendar has been |
| OAUTHBEARER and XOAUTH2 for generic IMAP | REQ-PRV-33 | D8 and D42: no host Tier 3a can reach offers OAuth to Fini today | `draft-ietf-mailmaint-oauth-public` is published as an RFC, or a self-hosted user asks for it |

## Milestone requirement tables

Regenerated by the coverage script below (`--write`) from the assignment rules. Do not edit these tables by hand: to move an id, add an override row and its decisions row, then run `--write`. Each id appears exactly once across M0, M1, M2, M3, M4 and Later.

<!-- coverage:begin -->

### M0 — 8 requirements

| Area | REQ ids |
|---|---|
| PRV | REQ-PRV-04 |
| RDR | REQ-RDR-05 |
| ATT | REQ-ATT-32 |
| AGT | REQ-AGT-10 |
| PLT | REQ-PLT-01, REQ-PLT-24 |
| SEC | REQ-SEC-35, REQ-SEC-38 |

### M1 — 359 requirements

| Area | REQ ids |
|---|---|
| USR | REQ-USR-01, REQ-USR-02, REQ-USR-03, REQ-USR-04, REQ-USR-05, REQ-USR-06, REQ-USR-07, REQ-USR-08, REQ-USR-09, REQ-USR-10, REQ-USR-12, REQ-USR-13, REQ-USR-14, REQ-USR-15, REQ-USR-16, REQ-USR-17, REQ-USR-18, REQ-USR-19, REQ-USR-20, REQ-USR-21, REQ-USR-22, REQ-USR-23, REQ-USR-24, REQ-USR-25, REQ-USR-26, REQ-USR-27, REQ-USR-28 |
| PRV | REQ-PRV-01, REQ-PRV-02, REQ-PRV-03, REQ-PRV-05, REQ-PRV-10, REQ-PRV-11, REQ-PRV-12, REQ-PRV-13, REQ-PRV-22, REQ-PRV-23, REQ-PRV-24, REQ-PRV-26, REQ-PRV-27, REQ-PRV-28, REQ-PRV-29, REQ-PRV-30, REQ-PRV-32, REQ-PRV-38 |
| TRI | REQ-TRI-01, REQ-TRI-02, REQ-TRI-03, REQ-TRI-04, REQ-TRI-05, REQ-TRI-06, REQ-TRI-07, REQ-TRI-08, REQ-TRI-09, REQ-TRI-10, REQ-TRI-11, REQ-TRI-14, REQ-TRI-15, REQ-TRI-16, REQ-TRI-17, REQ-TRI-18, REQ-TRI-19, REQ-TRI-20, REQ-TRI-21, REQ-TRI-22, REQ-TRI-23, REQ-TRI-24, REQ-TRI-25, REQ-TRI-26, REQ-TRI-27, REQ-TRI-28, REQ-TRI-29, REQ-TRI-30, REQ-TRI-31, REQ-TRI-33, REQ-TRI-34, REQ-TRI-35, REQ-TRI-36, REQ-TRI-37, REQ-TRI-38, REQ-TRI-39, REQ-TRI-40, REQ-TRI-41, REQ-TRI-42, REQ-TRI-43, REQ-TRI-44, REQ-TRI-45, REQ-TRI-46, REQ-TRI-47, REQ-TRI-48, REQ-TRI-49, REQ-TRI-50, REQ-TRI-51, REQ-TRI-52 |
| RDR | REQ-RDR-01, REQ-RDR-02, REQ-RDR-03, REQ-RDR-04, REQ-RDR-06, REQ-RDR-07, REQ-RDR-08, REQ-RDR-09, REQ-RDR-10, REQ-RDR-11, REQ-RDR-12, REQ-RDR-13, REQ-RDR-14, REQ-RDR-15, REQ-RDR-16, REQ-RDR-17, REQ-RDR-18, REQ-RDR-19, REQ-RDR-20, REQ-RDR-22, REQ-RDR-23, REQ-RDR-24, REQ-RDR-25, REQ-RDR-28, REQ-RDR-29, REQ-RDR-30, REQ-RDR-31, REQ-RDR-32, REQ-RDR-33, REQ-RDR-34, REQ-RDR-35 |
| CMP | REQ-CMP-01, REQ-CMP-02, REQ-CMP-03, REQ-CMP-04, REQ-CMP-05, REQ-CMP-06, REQ-CMP-07, REQ-CMP-08, REQ-CMP-09, REQ-CMP-10, REQ-CMP-11, REQ-CMP-12, REQ-CMP-13, REQ-CMP-14, REQ-CMP-15, REQ-CMP-17, REQ-CMP-18, REQ-CMP-19, REQ-CMP-20, REQ-CMP-21, REQ-CMP-22, REQ-CMP-23, REQ-CMP-24, REQ-CMP-25, REQ-CMP-26, REQ-CMP-27, REQ-CMP-28, REQ-CMP-29, REQ-CMP-30, REQ-CMP-31, REQ-CMP-38, REQ-CMP-39, REQ-CMP-40, REQ-CMP-41, REQ-CMP-42, REQ-CMP-43, REQ-CMP-44, REQ-CMP-45, REQ-CMP-46, REQ-CMP-47, REQ-CMP-48, REQ-CMP-50, REQ-CMP-51 |
| ATT | REQ-ATT-01, REQ-ATT-02, REQ-ATT-03, REQ-ATT-04, REQ-ATT-05, REQ-ATT-06, REQ-ATT-07, REQ-ATT-08, REQ-ATT-09, REQ-ATT-10, REQ-ATT-12, REQ-ATT-14, REQ-ATT-15, REQ-ATT-20, REQ-ATT-24, REQ-ATT-25, REQ-ATT-27, REQ-ATT-28, REQ-ATT-29, REQ-ATT-30, REQ-ATT-33, REQ-ATT-34, REQ-ATT-36, REQ-ATT-38 |
| SRC | REQ-SRC-01, REQ-SRC-02, REQ-SRC-03, REQ-SRC-05, REQ-SRC-06, REQ-SRC-07, REQ-SRC-09, REQ-SRC-10, REQ-SRC-11, REQ-SRC-12, REQ-SRC-13, REQ-SRC-20, REQ-SRC-21, REQ-SRC-22, REQ-SRC-23, REQ-SRC-26, REQ-SRC-27, REQ-SRC-28 |
| AGT | REQ-AGT-23, REQ-AGT-24, REQ-AGT-25 |
| KEY | REQ-KEY-01, REQ-KEY-03, REQ-KEY-04, REQ-KEY-05, REQ-KEY-06, REQ-KEY-07, REQ-KEY-08, REQ-KEY-09, REQ-KEY-10, REQ-KEY-11, REQ-KEY-12, REQ-KEY-13, REQ-KEY-14, REQ-KEY-15, REQ-KEY-16, REQ-KEY-18, REQ-KEY-19, REQ-KEY-20, REQ-KEY-21, REQ-KEY-22, REQ-KEY-23, REQ-KEY-24, REQ-KEY-25, REQ-KEY-26, REQ-KEY-27, REQ-KEY-30, REQ-KEY-32, REQ-KEY-34 |
| WIN | REQ-WIN-01, REQ-WIN-02, REQ-WIN-03, REQ-WIN-04, REQ-WIN-05, REQ-WIN-06, REQ-WIN-07, REQ-WIN-08, REQ-WIN-09, REQ-WIN-10, REQ-WIN-11, REQ-WIN-12, REQ-WIN-13, REQ-WIN-15, REQ-WIN-16, REQ-WIN-17, REQ-WIN-18, REQ-WIN-19, REQ-WIN-20, REQ-WIN-22, REQ-WIN-23, REQ-WIN-24, REQ-WIN-25, REQ-WIN-26 |
| MNU | REQ-MNU-01, REQ-MNU-02, REQ-MNU-03, REQ-MNU-04, REQ-MNU-05, REQ-MNU-06, REQ-MNU-08, REQ-MNU-09, REQ-MNU-10, REQ-MNU-11, REQ-MNU-12, REQ-MNU-13, REQ-MNU-16, REQ-MNU-17, REQ-MNU-18, REQ-MNU-19, REQ-MNU-20, REQ-MNU-21, REQ-MNU-22 |
| SET | REQ-SET-01, REQ-SET-02, REQ-SET-03, REQ-SET-04, REQ-SET-05, REQ-SET-06, REQ-SET-09, REQ-SET-12, REQ-SET-13, REQ-SET-14, REQ-SET-15, REQ-SET-16, REQ-SET-17, REQ-SET-18, REQ-SET-19, REQ-SET-21, REQ-SET-22, REQ-SET-23, REQ-SET-24, REQ-SET-26 |
| APP | REQ-APP-01, REQ-APP-02, REQ-APP-03, REQ-APP-04, REQ-APP-05, REQ-APP-06, REQ-APP-07, REQ-APP-08, REQ-APP-09, REQ-APP-10, REQ-APP-11, REQ-APP-12, REQ-APP-13, REQ-APP-14, REQ-APP-15, REQ-APP-16, REQ-APP-17, REQ-APP-18, REQ-APP-19 |
| PLT | REQ-PLT-02, REQ-PLT-03, REQ-PLT-04, REQ-PLT-05, REQ-PLT-06, REQ-PLT-07, REQ-PLT-08, REQ-PLT-10, REQ-PLT-11, REQ-PLT-13, REQ-PLT-14, REQ-PLT-15, REQ-PLT-16, REQ-PLT-17, REQ-PLT-18, REQ-PLT-19, REQ-PLT-20, REQ-PLT-21, REQ-PLT-22, REQ-PLT-23, REQ-PLT-25, REQ-PLT-27 |
| SEC | REQ-SEC-04, REQ-SEC-05, REQ-SEC-06, REQ-SEC-07, REQ-SEC-08, REQ-SEC-09, REQ-SEC-10, REQ-SEC-11, REQ-SEC-12, REQ-SEC-14, REQ-SEC-15, REQ-SEC-16, REQ-SEC-17, REQ-SEC-27, REQ-SEC-28, REQ-SEC-30, REQ-SEC-37, REQ-SEC-40 |

### M2 — 95 requirements

| Area | REQ ids |
|---|---|
| USR | REQ-USR-11 |
| TRI | REQ-TRI-12, REQ-TRI-13, REQ-TRI-32 |
| RDR | REQ-RDR-26, REQ-RDR-27 |
| CMP | REQ-CMP-34, REQ-CMP-35, REQ-CMP-36, REQ-CMP-37, REQ-CMP-52, REQ-CMP-53 |
| ATT | REQ-ATT-13, REQ-ATT-16, REQ-ATT-17, REQ-ATT-18, REQ-ATT-19, REQ-ATT-26, REQ-ATT-31, REQ-ATT-35, REQ-ATT-37 |
| SRC | REQ-SRC-04, REQ-SRC-14, REQ-SRC-15, REQ-SRC-16, REQ-SRC-17, REQ-SRC-18, REQ-SRC-19, REQ-SRC-24, REQ-SRC-25, REQ-SRC-29 |
| AGT | REQ-AGT-01, REQ-AGT-02, REQ-AGT-03, REQ-AGT-04, REQ-AGT-05, REQ-AGT-06, REQ-AGT-07, REQ-AGT-08, REQ-AGT-09, REQ-AGT-11, REQ-AGT-12, REQ-AGT-13, REQ-AGT-14, REQ-AGT-15, REQ-AGT-16, REQ-AGT-17, REQ-AGT-18, REQ-AGT-19, REQ-AGT-20, REQ-AGT-21, REQ-AGT-22, REQ-AGT-26, REQ-AGT-27, REQ-AGT-28, REQ-AGT-29, REQ-AGT-30, REQ-AGT-31, REQ-AGT-32, REQ-AGT-33, REQ-AGT-34, REQ-AGT-35, REQ-AGT-36 |
| KEY | REQ-KEY-28, REQ-KEY-29, REQ-KEY-31, REQ-KEY-33 |
| WIN | REQ-WIN-14 |
| MNU | REQ-MNU-07, REQ-MNU-23 |
| SET | REQ-SET-08, REQ-SET-10, REQ-SET-11, REQ-SET-20, REQ-SET-25 |
| PLT | REQ-PLT-09, REQ-PLT-12, REQ-PLT-26 |
| SEC | REQ-SEC-01, REQ-SEC-18, REQ-SEC-19, REQ-SEC-20, REQ-SEC-21, REQ-SEC-22, REQ-SEC-23, REQ-SEC-24, REQ-SEC-25, REQ-SEC-26, REQ-SEC-29, REQ-SEC-31, REQ-SEC-32, REQ-SEC-33, REQ-SEC-34, REQ-SEC-36, REQ-SEC-39 |

### M3 — 24 requirements

| Area | REQ ids |
|---|---|
| PRV | REQ-PRV-06, REQ-PRV-07, REQ-PRV-08, REQ-PRV-09, REQ-PRV-14, REQ-PRV-15, REQ-PRV-16, REQ-PRV-17, REQ-PRV-19, REQ-PRV-20, REQ-PRV-21, REQ-PRV-25, REQ-PRV-34, REQ-PRV-35, REQ-PRV-36, REQ-PRV-37 |
| RDR | REQ-RDR-21 |
| CMP | REQ-CMP-16, REQ-CMP-49 |
| ATT | REQ-ATT-21 |
| SRC | REQ-SRC-08 |
| SET | REQ-SET-07 |
| SEC | REQ-SEC-02, REQ-SEC-13 |

### M4 — 7 requirements

| Area | REQ ids |
|---|---|
| ATT | REQ-ATT-11 |
| KEY | REQ-KEY-02, REQ-KEY-17 |
| WIN | REQ-WIN-21 |
| MNU | REQ-MNU-14, REQ-MNU-15 |
| SEC | REQ-SEC-03 |

### Later — 7 requirements

| Area | REQ ids |
|---|---|
| PRV | REQ-PRV-18, REQ-PRV-31, REQ-PRV-33 |
| CMP | REQ-CMP-32, REQ-CMP-33 |
| ATT | REQ-ATT-22, REQ-ATT-23 |

<!-- coverage:end -->

## Risk register

Each spike has a kill criterion, meaning the result that ends the approach, and a pivot, meaning what Fini does instead. A pivot is taken without waiting for Patrick and recorded as a decisions row on the same day (D108). The register also lists the product risks that the spikes do not cover.

| # | Risk | Kill criterion | Pivot | Effect on milestones |
|---|---|---|---|---|
| R1 (S1) | No renderer gives acceptable HTML mail inside GPUI | Blitz scores below 34/40 or has a 0 on a critical message, **and** WebView fails either the overlay bar (palette fully visible, no flash) or the keys bar (five keys reach GPUI on first press after a click in the body) | Option C from `04`: Fini's own renderer over the sanitised HTML, with "Open in browser" for the original. Re-run the Blitz harness on every Blitz release. If Option C also scores below 24/40, escalate: M1 ships reading with Option C plus the browser hand-off, and REQ-RDR-09 is measured against Option C | M1 reading requirements do not move. Fidelity is lower until Blitz passes |
| R2 (S2) | GPUI cannot host Quick Look or start a native drag | Quick Look cannot be opened from a GPUI window after two days, or no drag session can be started from a GPUI view through `objc2` | Quick Look: "Open with Preview" through Open With (REQ-ATT-09) for `Space`. Drag-out: the attachment strip gets a native `NSView` drag source in `fini-platform`; if that also fails, Save All and Save As carry M1 and REQ-ATT-06 moves to M2 by an override row and a decisions row | M1 exit can still be met. Attachment quality drops until fixed |
| R3 (S3) | FTS5 inside SQLCipher is too slow at 500,000 messages, or wiping a large account costs too much | p95 query time above 50 ms at 500,000 messages with encryption on, **or** the wipe plus `VACUUM` of a 500,000-message account takes more than 120 s or needs more than 1.1× the store size in temporary disk | Taken in this order, each with its decisions row. (a) Wipe cost only: create the store with `auto_vacuum=INCREMENTAL` and run the wipe's space reclaim as `incremental_vacuum` in background chunks, amending REQ-SEC-29's `VACUUM`. (b) Wipe cost still over, or query time over: one SQLCipher FTS database per account, keyed by HKDF from the store key and attached at query time, so a wipe deletes one file and each query scans a smaller index. Index content stays inside SQLCipher (REQ-SRC-29 holds), and REQ-PLT-26's "no separate index file" is amended. (c) Query time still over: index only the last 24 months locally and serve older mail from provider search | Only M2 depends on it. M1 uses provider search plus the five-minute local merge (REQ-SRC-23) from the SQLCipher store |
| R4 (S4) | Google blocks or expires the unverified in-production client | The day-8 refresh fails with `invalid_grant`, or Google shows "This app is blocked" for `gmail.modify` on an unverified External app | Fall back to Testing mode, with the one-key weekly re-auth (REQ-PRV-10) as a stated limitation, and cost Google verification plus a CASA assessment as a separate decision. The Deverge Workspace uses an Internal app, which this risk does not touch | M1 exit still possible, with a weekly re-auth prompt. VISION's "fail visibly" principle keeps it honest |
| R5 (S5) | The never-send rule cannot be enforced in types inside one process | `HumanCaller` can be built from `fini-mcp` through a re-export or a blanket impl that cannot be sealed, or `fini-send` cannot be kept out of `fini-mcp`'s tree while `fini-app` links both | Move the MCP server into a separate `fini-mcpd` process that never links `fini-send` and talks to the app over the existing socket. This ends VISION's "one process, two front doors" for MCP only | M2 grows by the process split. M1 is unaffected, because MCP ships in M2 |
| R6 | Gmail API quotas or `history.list` gaps make sync unreliable on a large mailbox | More than one forced full resync a week on any of Patrick's accounts during M1 dogfooding | Longer polling with `historyId` checkpoints every page; the resumable full sync of REQ-PRV-13 is a normal path, not an error | Can extend M1 by the time it takes to fix |
| R7 | The classifier puts critical mail outside the Critical band | Any critical message (contract, legal, money, account security) found outside Critical or "possibly critical" during M1 dogfooding | Add the sender to a detector pack (REQ-TRI-10) the same day. If it happens twice in a week, widen the possibly-critical keyword scan (REQ-TRI-38) | Blocks M1 exit until 10 clean days are logged |
| R8 | GPUI changes upstream break Fini | A GPUI release that Fini needs (accessibility, Windows) breaks the build for more than a week | Pin GPUI to a known-good commit, upgrade on a branch, and report bugs upstream (`14`, limitations) | Slips M4 more than M1 |
| R9 | Microsoft tenant admin consent blocks client M365 tenants | Publisher verification (D40) is not granted before M3 work completes | Ship M3 for personal Outlook.com and Deverge only; client tenants wait, with the admin-approval notice of REQ-PRV-37 | M3 exit uses Outlook.com |
| R10 | No client Workspace admin trusts the BYO client and gives written consent (D4), a third party Fini does not control | No consenting client by the end of M1 feature work (the day `M1.md` is complete); and, for the M2 step, none by the end of M2 feature work | M1 exits with personal Gmail and the Deverge Workspace; client accounts stay in Gmail on the web, the M1 log says so, and Superhuman is still cancelled. REQ-USR-19 moves to M2 by an override row (D115), and agents on client accounts wait for the same consent. If no client has consented by the end of M2 feature work, M2 exits without it and REQ-USR-19 moves to Later with the trigger "a client admin consents" | Neither M1 nor M2 can stall on a third party. REQ-USR-19 counts in the first milestone after a client consents |

## Dependencies between milestones

```
M0 spikes ──► M1 Google, all accounts ──► M2 agents + local index ──┬──► M3 Microsoft + IMAP
   S3 ─────────────────────────────────►(local index)              └──► M4 Windows
   S5 ─────────────────────────────────►(MCP surface)
```

| Milestone | Needs | Why |
|---|---|---|
| M1 | S1, S2, S4, S5 from M0 | The reader needs a renderer (S1). Attachments need Quick Look and drag (S2). Sign-in needs the production OAuth path (S4). The crate layout and the send crate are fixed by S5 before any compose code is written |
| M2 | M1 complete; S3 from M0 | Agents act on the store, sync and triage model that M1 proves on real mail. The local index, offline search and the attachment library need S3's answer. The MCP surface relies on the type-level guard from S5 |
| M3 | M2 complete | The unified inbox and per-account state already exist from M1. M3 waits for M2 so that the MCP tool contracts (`08`) are fixed before a second provider has to satisfy them, and so that one provider surface changes at a time |
| M4 | M2 complete; M3 optional | Windows ships what exists when it starts. The Windows type-check (REQ-PLT-02) and stub platform traits (REQ-USR-17) keep the cost of M4 bounded from M1 onwards; M4 is not planned (D131). M3 and M4 can run in parallel |
| Later items | Their named triggers | See "Later" |

## Deliberately out of scope

These are not in any milestone and not in Later. Bringing one in needs a new spec file and a decisions row, not a roadmap edit.

- **Any agent send path.** No MCP tool, prompt or rule sends, forwards, redirects or deletes mail (REQ-USR-11, REQ-AGT-09). This is a product boundary, not a deferral.
- **Cloud AI as a dependency.** Fini ships no model and requires no cloud AI (REQ-USR-10). A cloud endpoint stays an opt-in per account.
- **A Fini-operated server.** No hosted sync, relay, push service or shared OAuth client for Google. Every token stays on the user's machine.
- **Mobile clients.** The Gmail iOS app is the mobile client, which is why every triage state is a Gmail label (VISION).
- **Chat, CRM and shared inboxes** (REQ-USR-20).
- **Creating or editing calendar events.** The calendar is read-only (D178): it reads events and answers invites only.
- **A rich-text (WYSIWYG) editor.** Compose is Markdown and plain text (`05`, D2). Revisit only if dogfooding shows Markdown blocks real mail.
- **Mac App Store distribution and sandboxing** (D26).
- **Linux.** GPUI supports it, but no milestone targets it. The platform trait keeps it possible.
- **POP3, Exchange Web Services and on-premises Exchange.** Graph and IMAP cover what Patrick and his clients use.
- **Remote MCP access over the network.** MCP is local-only (D30). A cloud agent reaches Fini through a local bridge that the user runs.

## Decisions

| # | Decision | Rejected options |
|---|---|---|
| D49 | M1 is multi-account Google with the unified inbox, so Patrick can cancel Superhuman at M1 exit; MCP and agents stay in M2. Supersedes D100 | D100's single-account M1: Deverge and client mail would go back to Gmail on the web until M2, so the M1 exit could not honestly include the cancellation |
| D102 | "Per provider" in REQ-PRV-20 and REQ-PRV-34 means the providers shipped by that milestone. JMAP is Later and its case is re-run when it ships | Holding both in Later until JMAP ships: it would leave M3's core mapping uncounted |
| D104 | The attachment library ships in M2 with the local index | Library in M1: its search needs the index, and its value grows with account count |
| D105 | Calendar invite cards and iTIP replies are Later, per VISION. Superseded by D178 to D180: invites are answered through Google Calendar, not by iTIP mail | M1: an iTIP reply is a send path and needs its own never-send review |
| D106 | The Windows CI build (REQ-PLT-02) and stub platform traits (REQ-USR-17) are required from M1 | Starting Windows work in M4: macOS-only assumptions would accumulate unchecked |
| D107 | M0 is time-boxed to five working days plus the OAuth day-8 wait, and closes by working day 9 | Open-ended spikes: the renderer question could absorb weeks |
| D108 | A spike that hits its kill criterion takes its pivot at once and records a decisions row, without waiting for Patrick | Blocking on an answer: contradicts GOAL-BRIEF "never block on him" |
| D109 | The four-class classifier, Screener, mute and snooze ship in M1, following D13 | VISION's narrower MVP (Important/Other split only, snooze Later) |
| D110 | The local index is FTS5 (`unicode61` plus `trigram`) inside the SQLCipher store (D39, D60), spiked in M0 as S3 and shipped in M2. Supersedes D103's tantivy index | Encrypted tantivy (D9, D103): D60 rejected it; spiking it would leave the chosen design untested. Index in M1: VISION lists local FTS as Later, and M1 search is provider-native plus the five-minute local merge |
| D111 | Requirements are assigned by the ordered rule list in "How a requirement is assigned", applied by the coverage script, with an override table for justified exceptions. Supersedes D101's "first milestone whose exit test can run its whole acceptance line" | D101's rule: circular for M1 and M2, whose exit tests are "every requirement in this table passes", so new ids needed judgement |
| D112 | Requirements counted in M2 or M3 whose acceptance has a Google case record that case as a `google-half` line in `M1.md` before the M1 dogfood starts | Splitting each into a Google and a cross-provider requirement: doubles ids in 02, 06 and 15, which this file does not own. Testing nothing until M3: Patrick would rely on untested token handling and header trust |
| D113 | The deterministic rules engine (REQ-AGT-23 to REQ-AGT-25) ships in M1 by override; REQ-AGT-26, whose acceptance needs an MCP client, ships in M2 | All REQ-AGT ids in M2: M1 classification would have no engine (REQ-USR-09) |
| D114 | Milestone evidence files use one line per id, `- <REQ id> \| pass or google-half \| <evidence>`, and completion is set equality with the milestone's table | Counting distinct ids: passes with the wrong ids or with ids mentioned in passing |
| D115 | If no client admin consents by the end of M1 feature work, M1 exits without client accounts and REQ-USR-19 moves to M2 by override; if none by the end of M2 feature work, it moves to Later with the trigger "a client admin consents" | Blocking M1 or M2 on a third party's consent |
| D116 | M3's "no data loss" is the `fini-diag reconcile` record checked by REQ-MAP-17 | Patrick's impression after five days: not checkable, and a lost draft or outbox item would go unseen |
| D117 | S3's limits: p95 ≤ 50 ms at 500,000 messages, wipe plus `VACUUM` ≤ 120 s with ≤ 1.1× store size of temporary disk; pivots in the order incremental vacuum, per-account FTS database, 24-month local window | A query-time bar only: the wipe of REQ-SEC-29 rewrites the whole store and could take minutes on a large account |
| D118 | Requirements placed in M4 by rule 4 whose text does not begin "On Windows" record their macOS case as a `macos-half` line in `M1.md` before the M1 dogfood starts; `--macos-half` prints the set and REQ-MAP-15 checks it. Extends D112 and D114 | Moving them to M1 by override: their Windows case needs a running Windows UI, so the M1 count would claim a pass that cannot run. Testing nothing until M4: the macOS behaviour is relied on from M1 untested |

## Limitations and how they are overcome

| Limitation | How it is overcome |
|---|---|
| Other spec files are still being revised, so ids can appear or disappear after this file is written | The coverage script proposes a milestone for each new id by the assignment rules, `--write` places it, and retired ids drop out. REQ-MAP-01, REQ-MAP-02 and REQ-MAP-14 gate every merge |
| The assignment rules match words in acceptance lines, so a rewording can move an id | `rule_mismatch` and the `PLACED` lines show every move when the script runs; a wrong move is corrected by an override row with its decisions row |
| M1 holds most of the requirements, so a single exit criterion hides progress | `docs/milestones/M1.md` records each requirement's evidence as it passes (REQ-MAP-08). The 10-day dogfood begins only when that file is complete |
| The OAuth spike cannot finish inside five working days | It starts on day 1 and runs in the background. M0 closes on day 9 (D107) |
| Assigning cross-provider requirements to the last provider delays when they count | Their Google case is tested in M1 and recorded as a `google-half` line (D112, REQ-MAP-15). Only the count moves |
| Rule 4 counts a macOS requirement that adds a Windows case in M4, although its macOS behaviour ships in M1 | Its macOS case is tested in M1 and recorded as a `macos-half` line (D118, REQ-MAP-15). Only the count moves |
| Some requirements are built in M1 but counted in M2 because one clause of their acceptance needs an MCP client or the local index (for example REQ-PLT-12 and REQ-ATT-13) | The behaviour still ships in M1 and is dogfooded there. The requirement counts when its whole acceptance line can run, so no partial pass is recorded |
| Spike pass bars are measured on Patrick's corpus, which may not represent other users | Fini is built for Patrick first (`01`). The corpus covers each mail class and the common senders |

## Requirements

- **REQ-MAP-01** Every REQ id defined in the other 15 spec files appears in exactly one milestone table (M0, M1, M2, M3, M4 or Later) in this file.
  Acceptance: the coverage script below prints `unassigned=0 duplicated=0` and exits 0.
- **REQ-MAP-02** The milestone tables list no REQ id that is not defined in a spec file.
  Acceptance: the coverage script prints `unknown=0`.
- **REQ-MAP-03** The milestone tables are reproducible from the spec: regenerating them on an unchanged spec changes nothing.
  Acceptance: running the script with `--write` and then `git diff --exit-code docs/spec/16-roadmap.md` exits 0.
- **REQ-MAP-04** Every requirement whose acceptance line runs on Windows is in M4, except ids placed by an override row or a spike's "Proves" cell (REQ-USR-17 and REQ-PLT-01 today).
  Acceptance: the coverage script prints `windows_outside_m4=0`.
- **REQ-MAP-05** Every requirement whose acceptance line names Microsoft, Graph, Outlook, IMAP, JMAP or Dovecot is in M3 or Later, except ids placed by an override row or a spike's "Proves" cell (REQ-USR-25 today).
  Acceptance: the coverage script prints `provider_outside_m3=0`.
- **REQ-MAP-06** Each of M0, M1, M2, M3 and M4 has a written exit criterion.
  Acceptance: `grep -c '^\*\*Exit criterion\.\*\*' docs/spec/16-roadmap.md` prints 5.
- **REQ-MAP-07** Each of the five spikes has a row in the risk register with a kill criterion and a pivot.
  Acceptance: `grep -cE '^\| R[1-5] \(S[1-5]\) \|' docs/spec/16-roadmap.md` prints 5, and no cell in those rows is empty.
- **REQ-MAP-08** A milestone is declared complete only when the set of REQ ids on `pass` evidence lines in `docs/milestones/<M>.md` (format in "Milestone evidence files") equals the set of ids in that milestone's table.
  Acceptance: for a completed milestone M, `comm -3 <(bash /tmp/map-coverage.sh --ids M) <(grep -E '^- REQ-[A-Z]+-[0-9]+ \| pass \| [^ ]' docs/milestones/M.md | cut -d' ' -f2 | sort -u)` prints nothing.
- **REQ-MAP-09** Each spike ends with a report in `docs/spikes/` whose last line is `Verdict: pass` or `Verdict: pivot — D<n>`, and each pivot has a matching row in `decisions.md`.
  Acceptance: the five spike files named in M0's exit criterion exist, each ending in a Verdict line, and every `D<n>` named in a pivot verdict appears as a row in `docs/spec/decisions.md`.
- **REQ-MAP-10** M0 closes no later than working day 9 after kickoff.
  Acceptance: the latest `Date:` line across the five spike reports is at most 9 working days after the kickoff date in VISION.md.
- **REQ-MAP-11** M1 ends with Patrick using only Fini for all his Google accounts for 10 consecutive working days and cancelling Superhuman.
  Acceptance: `docs/dogfood/m1.md` lists 10 consecutive working-day entries, each marked "Fini only" and naming the connected Google accounts (personal Gmail, the Deverge Workspace and the consenting client Workspace, or the R10 pivot's note that client accounts stay in Gmail on the web), and records the Superhuman cancellation date.
- **REQ-MAP-12** No milestone depends on a milestone with a higher number.
  Acceptance: in the dependency table, every milestone named in a "Needs" cell has a lower number than the milestone in that row.
- **REQ-MAP-13** Every item in the Later bucket names a trigger that brings it back into a milestone.
  Acceptance: every row of the Later table has a non-empty "Trigger that brings it back" cell, and every REQ id in the Later milestone table appears in one of those rows or carries a Later marker in its own text.
- **REQ-MAP-14** Every REQ id sits at the milestone the ordered assignment rules give it, and every override row names an existing decisions row.
  Acceptance: the coverage script prints `rule_mismatch=0 override_bad=0`, and in check mode prints one `PROPOSED <id> <milestone> rule=<rule>` line for each id not yet in a table.
- **REQ-MAP-15** Before the M1 dogfood starts, `docs/milestones/M1.md` holds a `google-half` evidence line for exactly the ids the Google-half rule selects, and a `macos-half` evidence line for exactly the ids the macOS-half rule selects.
  Acceptance: `comm -3 <(bash /tmp/map-coverage.sh --google-half) <(grep -E '^- REQ-[A-Z]+-[0-9]+ \| google-half \| [^ ]' docs/milestones/M1.md | cut -d' ' -f2 | sort -u)` prints nothing, and `comm -3 <(bash /tmp/map-coverage.sh --macos-half) <(grep -E '^- REQ-[A-Z]+-[0-9]+ \| macos-half \| [^ ]' docs/milestones/M1.md | cut -d' ' -f2 | sort -u)` prints nothing.
- **REQ-MAP-16** Each risk the plan does not control has a row in the risk register with a kill criterion and a pivot, including client-admin consent for REQ-USR-19.
  Acceptance: `grep -cE '^\| R10 \|' docs/spec/16-roadmap.md` prints 1, and that row's kill criterion and pivot cells are not empty.
- **REQ-MAP-17** M3's "no data loss" is a recorded check that passes.
  Acceptance: `jq -e 'group_by(.date) | length >= 5 and all(.[]; all(.[]; .messages_mismatch == 0 and .labels_mismatch == 0 and .drafts_mismatch == 0 and .outbox_lost == 0))' docs/dogfood/m3-reconcile.json` exits 0, and every account connected during the window has a record on each of those dates.

## Coverage script

Run it from anywhere in the repository. It is the only thing that edits the milestone tables.

```sh
# check: per-milestone counts, a PROPOSED line per unassigned id, and the MAP-COVERAGE line
sed -n '/^```bash map-coverage$/,/^```$/p' docs/spec/16-roadmap.md | sed '1d;$d' > /tmp/map-coverage.sh && bash /tmp/map-coverage.sh
# every id with its milestone and deciding rule; the ids in one milestone; the M1 Google-half set
bash /tmp/map-coverage.sh --propose
bash /tmp/map-coverage.sh --ids M1
bash /tmp/map-coverage.sh --google-half
bash /tmp/map-coverage.sh --macos-half
# print regenerated tables, or rewrite them in place
bash /tmp/map-coverage.sh --regen
bash /tmp/map-coverage.sh --write
```

```bash map-coverage
#!/usr/bin/env bash
# map-coverage: every REQ id in docs/spec/NN-*.md (except REQ-MAP) sits in exactly one milestone
# table between the coverage markers of docs/spec/16-roadmap.md, at the milestone the ordered
# assignment rules ("How a requirement is assigned") give it.
# Modes: (none) check and report; --propose print every id with its milestone and rule;
#        --regen print regenerated tables; --write rewrite them in place;
#        --ids <M> print the ids the table puts in milestone M; --google-half print the M1 Google-half set;
#        --macos-half print the M1 macOS-half set.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit 2
R=docs/spec/16-roadmap.md
ORDER="USR PRV TRI RDR CMP ATT SRC AGT KEY WIN MNU SET APP PLT SEC"
MILESTONES="M0 M1 M2 M3 M4 Later"
MODE="${1:-check}"
count() { printf '%s\n' "$1" | grep -c . || true; }
# One line per requirement: id <TAB> requirement text <TAB> acceptance text.
reqs=$(awk 'function flush(){ if (id!="") print id "\t" r "\t" a; id="" }
  FNR==1{flush()} /^#/{flush(); next}
  /^- \*\*REQ-[A-Z]+-[0-9]+\*\*/{flush(); id=$2; gsub(/\*/,"",id); r=$0; a=""; next}
  id!="" && /^  Acceptance:/{a=a " " $0; next}
  id!="" {r=r " " $0} END{flush()}' docs/spec/[0-9][0-9]-*.md | tr -d '\r' | grep -v '^REQ-MAP-')
spec=$(printf '%s\n' "$reqs" | cut -f1 | sort)
u_spec=$(printf '%s\n' "$spec" | sort -u)
spec_dup=$(printf '%s\n' "$spec" | uniq -d || true)
# Rule inputs written by hand in this file. Markers are matched only as whole lines.
overrides=$(sed -n '/^<!-- overrides:begin -->$/,/^<!-- overrides:end -->$/p' "$R" | awk -F'|' '$2 ~ /REQ-/{gsub(/ /,"",$2); gsub(/ /,"",$3); print $2 " " $3 " " $4}')
proves=$(grep -E '^\| S[1-5] \|' "$R" | awk -F'|' '{print $(NF-1)}' | grep -oE 'REQ-[A-Z]+-[0-9]+' | sort -u || true)
later_rows=$(sed -n '/^## Later$/,/^## /p' "$R" | grep -E '^\| ' | grep -oE 'REQ-[A-Z]+-[0-9]+' | sort -u || true)
known_d=$(grep -oE '^\| D[0-9]+ \|' docs/spec/decisions.md | grep -oE 'D[0-9]+' | sort -u)
# Rules, applied top to bottom; the first match decides.
proposals=$(printf '%s\n' "$reqs" | OV="$overrides" PR="$proves" LA="$later_rows" awk -F'\t' '
  BEGIN { ov=ENVIRON["OV"]; pr=ENVIRON["PR"]; la=ENVIRON["LA"]; n=split(ov,o,"\n"); for(i=1;i<=n;i++){split(o[i],f," "); if(f[1]!="") OV[f[1]]=f[2]}
          n=split(pr,p,"\n"); for(i=1;i<=n;i++) if(p[i]!="") PR[p[i]]=1
          n=split(la,l,"\n"); for(i=1;i<=n;i++) if(l[i]!="") LA[l[i]]=1 }
  { id=$1; r=$2; a=$3; both=r " " a
    if (id in OV)                                                            { print id, OV[id], "1-override"; next }
    if (id in PR)                                                            { print id, "M0", "2-spike"; next }
    if ((r ~ /\(Milestone: Later|\(Later milestone|\(Later\)/ && r !~ /local.index/) || (id in LA)) { print id, "Later", "3-later"; next }
    if (a ~ /on Windows|Windows 11|pc-windows|Credential Manager/ || r ~ /\*\* On Windows/) { print id, "M4", "4-windows"; next }
    if (a ~ /(^|[^A-Za-z])Graph([^A-Za-z]|$)|Microsoft|AADSTS|IMAP|JMAP|Dovecot|Outlook|M365|PERMANENTFLAGS/) { print id, "M3", "5-provider"; next }
    if (both !~ /no local index|before the local index exists/ && both ~ /local index|local-index|search index|FTS|offline search|[Ll]ibrary (row|search|filter)|attachment library|The library|fini-extract|network disabled/) { print id, "M2", "6-index"; next }
    if (id ~ /^REQ-AGT-/ || (a !~ /MCP disabled|MCP off/ && a ~ /MCP|[^a-z]bob[^a-z]|[Ii]nbox.agent|fini-agent|Agent Drafts|agent draft|an agent|set_class|events_since|agents_paused|-320[0-9][0-9]|get_thread|set_labels|mark_done|list_threads|list_accounts|tools\/list|read:body|per-agent|remote endpoint|cloud (key|host)|relay|read call/)) { print id, "M2", "7-agent"; next }
    print id, "M1", "8-default" }' | sort)
prop_of() { printf '%s\n' "$proposals" | awk -v id="$1" '$1==id{print $2; exit}'; }
block=$(sed -n '/^<!-- coverage:begin -->$/,/^<!-- coverage:end -->$/p' "$R")
pairs=$(printf '%s\n' "$block" | awk '/^### /{m=$2; next} {s=$0; while (match(s,/REQ-[A-Z]+-[0-9]+/)) {print m" "substr(s,RSTART,RLENGTH); s=substr(s,RSTART+RLENGTH)}}')
table=$(printf '%s\n' "$pairs" | awk '$1!="Unassigned"{print $2}' | grep . | sort)
u_table=$(printf '%s\n' "$table" | sort -u)
unassigned=$(comm -23 <(printf '%s\n' "$u_spec") <(printf '%s\n' "$u_table") | grep . || true)
duplicated=$(printf '%s\n' "$table" | uniq -d || true)
unknown=$(comm -13 <(printf '%s\n' "$u_spec") <(printf '%s\n' "$u_table") | grep . || true)
mismatch=$(join <(printf '%s\n' "$pairs" | awk '$1!="Unassigned"{print $2, $1}' | sort) <(printf '%s\n' "$proposals") | awk '$2!=$3{print $1 "(" $2 "->" $3 ")"}')
# Heuristic cross-checks, independent of the rule order. Ids placed by an override or a spike are exempt.
exempt=$(printf '%s\n' "$proposals" | awk '$3=="1-override"||$3=="2-spike"{print $1}')
heur() { printf '%s\n' "$reqs" | awk -F'\t' -v pat="$1" '$3 ~ pat {print $1}' | grep -vFx -f <(printf '%s\n' "$exempt" | grep . || echo none) || true; }
win_bad=""; for id in $(heur 'on Windows|Windows 11|pc-windows|Credential Manager'); do
  [ "$(prop_of "$id")" = M4 ] || win_bad="$win_bad $id"; done
prov_bad=""; for id in $(heur '(^|[^A-Za-z])Graph([^A-Za-z]|$)|Microsoft|AADSTS|IMAP|JMAP|Dovecot|Outlook|M365'); do
  case "$(prop_of "$id")" in M3|Later) ;; *) prov_bad="$prov_bad $id";; esac; done
# Overrides must each cite a decisions row that exists.
ov_bad=$(printf '%s\n' "$overrides" | grep . | while read -r id m reason; do
  d=$(printf '%s\n' "$reason" | grep -oE 'D[0-9]+' | head -1)
  { [ -n "$d" ] && printf '%s\n' "$known_d" | grep -qx "$d"; } || echo "$id"; done)
# Google half: ids counted in M2 or M3 whose acceptance names Gmail, Google, the Keychain or a token,
# except ids placed by the local-index rule, and agent-rule ids whose only such mention is Gmail.
google_half=$(join -t$'\t' <(printf '%s\n' "$reqs" | awk -F'\t' '{print $1 "\t" $3}' | sort -t$'\t' -k1,1) \
    <(printf '%s\n' "$proposals" | awk '{print $1 "\t" $2 "\t" $3}' | sort -t$'\t' -k1,1) |
  awk -F'\t' '($3=="M2"||$3=="M3") && $4!="6-index" {
    sec = ($2 ~ /Keychain|SecItem|access-token|refresh token|token value/)
    goo = ($2 ~ /Gmail|Google|mx\.google\.com|per provider|each provider|every provider/)
    if (sec || (goo && $4!="7-agent")) print $1 }' | sort)
# macOS half: ids placed by the Windows rule whose requirement text does not begin "On Windows".
macos_half=$(join -t$'\t' <(printf '%s\n' "$reqs" | awk -F'\t' '{print $1 "\t" $2}' | sort -t$'\t' -k1,1) \
    <(printf '%s\n' "$proposals" | awk '{print $1 "\t" $3}' | sort -t$'\t' -k1,1) |
  awk -F'\t' '$3=="4-windows" && $2 !~ /\*\* On Windows/ {print $1}' | sort)
section() {
  local m=$1 l=$2 p row
  printf '\n### %s — %s requirements\n\n| Area | REQ ids |\n|---|---|\n' "$m" "$(count "$l")"
  for p in $ORDER; do
    row=$(printf '%s\n' "$l" | grep "^REQ-$p-" | sort -t- -k3,3n | paste -sd, - | sed 's/,/, /g' || true)
    [ -n "$row" ] && printf '| %s | %s |\n' "$p" "$row"
  done
  return 0
}
regen() {
  local m
  echo '<!-- coverage:begin -->'
  for m in $MILESTONES; do section "$m" "$(printf '%s\n' "$proposals" | awk -v m="$m" '$2==m{print $1}')"; done
  echo
  echo '<!-- coverage:end -->'
}
case "$MODE" in
  --propose) printf '%s\n' "$proposals"; exit 0 ;;
  --google-half) printf '%s\n' "$google_half" | grep . ; exit 0 ;;
  --macos-half) printf '%s\n' "$macos_half" | grep . ; exit 0 ;;
  --ids) printf '%s\n' "$pairs" | awk -v m="${2:-}" '$1==m{print $2}' | sort -u; exit 0 ;;
  --regen) regen; exit 0 ;;
  --write) new=$(mktemp); regen > "$new"
    for id in $unassigned; do printf 'PLACED %s %s\n' "$id" "$(printf '%s\n' "$proposals" | awk -v id="$id" '$1==id{print $2 " rule=" $3}')"; done
    awk -v f="$new" '/^<!-- coverage:begin -->$/{while ((getline l < f) > 0) print l; skip=1; next}
      /^<!-- coverage:end -->$/{skip=0; next} !skip' "$R" > "$R.tmp" && mv "$R.tmp" "$R"; rm -f "$new"
    echo "tables rewritten"; exit 0 ;;
esac
for m in $(printf '%s\n' "$block" | awk '/^### /{print $2}'); do
  printf 'MILESTONE %s reqs=%s\n' "$m" "$(printf '%s\n' "$pairs" | awk -v m="$m" '$1==m' | grep -c . || true)"
done
for id in $unassigned; do printf 'PROPOSED %s %s\n' "$id" "$(printf '%s\n' "$proposals" | awk -v id="$id" '$1==id{print $2 " rule=" $3}')"; done
[ -n "$duplicated" ] && echo "DUPLICATED:" $duplicated
[ -n "$unknown" ] && echo "UNKNOWN:" $unknown
[ -n "$spec_dup" ] && echo "SPEC-DUPLICATE-IDS:" $spec_dup
[ -n "$mismatch" ] && echo "RULE-MISMATCH:" $mismatch
[ -n "$win_bad" ] && echo "WINDOWS-OUTSIDE-M4:" $win_bad
[ -n "$prov_bad" ] && echo "PROVIDER-OUTSIDE-M3:" $prov_bad
[ -n "$ov_bad" ] && echo "OVERRIDE-WITHOUT-DECISION:" $ov_bad
nu=$(count "$unassigned"); nd=$(count "$duplicated"); nk=$(count "$unknown"); nm=$(count "$mismatch"); no=$(count "$ov_bad")
nw=$(count "$(echo $win_bad | tr ' ' '\n')"); np=$(count "$(echo $prov_bad | tr ' ' '\n')")
res=PASS; [ $((nu+nd+nk+nm+nw+np+no)) -eq 0 ] && [ -z "$spec_dup" ] || res=FAIL
echo "MAP-COVERAGE spec_reqs=$(count "$spec") assigned=$(count "$u_table") unassigned=$nu duplicated=$nd unknown=$nk rule_mismatch=$nm windows_outside_m4=$nw provider_outside_m3=$np override_bad=$no google_half=$(count "$google_half") macos_half=$(count "$macos_half") RESULT=$res"
[ "$res" = PASS ]
```

## References

- `docs/VISION.md`: MVP list, Later list, week-one spikes.
- `docs/GOAL-BRIEF.md`: provider tiers, "never block on Patrick".
- `02-accounts-providers.md`: tier table and "The honest call on generic".
- `03-inbox-triage.md`: "Scope: MVP and later" (D13).
- `04-reading-rendering.md`: "Week-one spike plan" and its decision rule.
- `06-attachments.md`: REQ-ATT-32 (Quick Look and drag-out spike) and the local-index milestone for text extraction.
- `07-search.md`: local index design (FTS5 inside SQLCipher, D60) and REQ-SRC-15's budget.
- `14-platform-architecture.md`: GPUI capability table, REQ-PLT-24 and REQ-PLT-26, limitations (Windows packaging, accessibility).
- `15-security-privacy.md`: REQ-SEC-20 (`HumanCaller`), REQ-SEC-29 (account wipe), REQ-SEC-38 (index at rest, aligned to FTS5 by D39).
- `08-agents-mcp.md`: REQ-AGT-10 (`HumanCaller`, `cargo tree` check).
- `docs/spec/decisions.md`: D4, D7, D8, D13, D22, D26, D30, D32, D33, D39, D40, D41, D42, D49, D60, D86, D102, D104–D118.
