# 07 — Search (SRC)

Covers how a query is typed, which engine answers it (the provider's own search, Fini's local index, or both), the operator language, unified search across accounts, saved searches, and the keyboard flow.

## Context

Patrick searches mail to find a specific thing: an invoice, the email with the API key, the contract a client sent, the last deploy failure. He already knows Gmail's operators (`from:`, `has:attachment`, `newer_than:`) and Superhuman's `/` to search. Two gaps in today's tools:

1. **Search is per account.** Gmail web and Superhuman search one account at a time. Finding "the invoice from Xero" means guessing which inbox it went to.
2. **Search needs the network.** Gmail search on a plane returns nothing.

VISION.md puts server-side search in the MVP ("Gmail search parity for free") and local full-text search later. This file specifies both, so the MVP's query path is built in a way the local index can join without a rewrite.

## Two engines, one query

**Provider-native search.** The query goes to each account's server.

- Gmail: `users.messages.list` and `users.threads.list` take a `q` parameter that supports most of the same syntax as the Gmail search box ([Gmail API guide](https://developers.google.com/gmail/api/guides/filtering); operators listed at [Gmail Help](https://support.google.com/mail/answer/7190?hl=en)).
- Microsoft Graph: `$search` on messages takes KQL property restrictions such as `from:`, `subject:` and `hasAttachments:`, defaults to from, subject and body, and returns at most 1,000 results ([Microsoft Learn](https://learn.microsoft.com/en-us/graph/search-query-parameter)).
- IMAP: `SEARCH` / `UID SEARCH` criteria (RFC 3501), with Gmail's `X-GM-RAW` extension when the server is Gmail.
- JMAP: `Email/query` filters (RFC 8621).

Strengths: complete (covers all mail on the server, not just what Fini has cached), and the result set matches what Patrick sees in Gmail web and on his phone.

**Local index.** [SQLite FTS5](https://sqlite.org/fts5.html) tables inside Fini's SQLCipher store, over the messages Fini has cached (decisions.md D39 and D60, which replace D9's tantivy; the reasoning is under Decisions). There is no separate index file or directory. The index is therefore encrypted at rest by the same SQLCipher key as the rest of the store (SEC D2), is updated in the same transaction as the message it indexes, and joins mutable state (labels, read, starred) in one SQL query.

Strengths: works offline, answers as you type (milliseconds), searches across every account in one query, and supports Fini's own fields (`class:`, `account:`, agent labels).

**How they combine.**

| State | Behaviour |
|---|---|
| Online, MVP (no local index yet) | Fan the query out to every account's provider in parallel; merge results by date under the paging rules below. |
| Online, local index present | Local results paint first (as you type); provider results arrive and merge in, de-duplicated by provider message ID. Provider results are authoritative for completeness. |
| Offline | Local results only, with a banner: "Offline — searching mail cached since <date>". |
| An account's search fails | Results from the other accounts show; the failing account shows an error chip with the reason and a retry key. |

## Query language

Fini's query language **is Gmail's**, with three Fini extensions. Patrick already knows it, and the Gmail API accepts it as is, so the main path needs no translation.

**Gmail operators supported everywhere Fini can support them**, checked against Google's operator reference ([Gmail Help 7190](https://support.google.com/mail/answer/7190?hl=en)): `from:`, `to:`, `cc:`, `bcc:`, `subject:`, `label:`, `in:` (`inbox`, `sent`, `drafts`, `anywhere`, `trash`, `spam`), `is:` (`unread`, `read`, `starred`, `important`), `has:` (`attachment`, `drive`, `document`, `spreadsheet`, `presentation`, `youtube`), `filename:` (a name or an extension, so PDFs are `filename:pdf`), `larger:`, `smaller:`, `after:`, `before:`, `older_than:`, `newer_than:`, `list:`, `deliveredto:`, `rfc822msgid:`, `category:`, quoted phrases, `-` for NOT, `OR` and `{ }` for OR, parentheses for grouping, and `AROUND`.

There is no `has:pdf` operator in Gmail. The operator list ships as one data file (`operators.toml`) that both the parser and autocomplete read, and a test compares it with the help page's list at each release, so autocomplete never offers an operator the server ignores. A `has:` value not in the file is underlined as a warning ("Gmail does not support `has:pdf`; use `filename:pdf`") but the query still runs.

**Fini extensions** (stripped before the query goes to a provider and applied by Fini):

| Operator | Meaning |
|---|---|
| `account:<name or address>` | Restrict to one or more accounts. A name with spaces goes in quotes: `account:"Acme Legal"` (D215). With a single account, only that provider is queried. |
| `class:critical`, `class:important`, `class:notifications`, `class:marketing` | The four mail classes from `03-inbox-triage.md`. Translated to the provider's class marker (below), so it runs on the server. |
| `agent:<client name>` | Messages an agent labelled, summarised or drafted for, from the audit log. Resolved locally to a set of message IDs (below). |

**How the extensions run when there is no local index (MVP).**

- **`account:`** only routes: the query goes to the named accounts and no others. An account is meant by its Description, its address or part of it, and the short label it had before D215.
- **`class:`** is translated, not stripped, on accounts whose Fini state storage is "On this account". There REQ-TRI-14 writes every inbox message's class to Gmail as exactly one `Fini/<class>` label, and Gmail search names a nested label lower-cased, with `-` for `/` and spaces, so `class:critical` becomes `label:fini-critical`, `class:important` becomes `label:fini-important`, `class:notifications` becomes `label:fini-notification` and `class:marketing` becomes `label:fini-marketing`. Each is sent together with the class's name from Fini 0.1.5 and earlier, as `{label:fini-critical label:fini-class-critical}`, so mail is found before and after the account's labels are renamed (03, REQ-TRI-14). A query of only `class:critical` therefore sends `q={label:fini-critical label:fini-class-critical}`, and never pages through all mail. On later tiers the translation targets the class marker `02-accounts-providers.md` defines for that provider (a Graph category, an IMAP or JMAP keyword); where a provider has none, the class is applied locally to the results and shown as a chip.
- **`class:` on "Local only" accounts** (decisions.md D16, REQ-TRI-47, the default for client Workspaces) is resolved from the local store, never from a provider label, because those accounts carry no `Fini/*` labels and a `label:fini-*` query would silently match nothing. Class is a column of the message row in the store. If `class:` is the whole query for that account, the matching messages come straight from the store, ordered by date, and nothing is sent to the provider. Otherwise the rest of the query runs on the provider as normal and its results are intersected with the store's set of message IDs for that class, with the same 10-page cap and chip as `agent:`. No `label:fini-*` term is ever sent to a Local-only account. In a query across several accounts, each account resolves `class:` by its own storage setting.
- **`agent:`** is resolved from the local audit log to the set of message IDs that client touched. If the rest of the query is empty, Fini shows that set directly: cached messages from the store, and the rest fetched with batched `users.messages.get` (`format=metadata`, at most 50 per batch request), ordered by date. If the rest of the query is not empty, the provider query runs as normal and its results are intersected with the set, for at most 10 pages per account; past that the chip says "`agent:` checked the newest 500 results per account".

**The documented rewrites (the only ones).** The provider query is re-serialised from the AST. These are the only changes Fini makes on the way, and the request log names each one applied:

1. `account:` and `agent:` are removed (applied as routing and as a local ID filter, above).
2. `class:` is replaced by the provider's class marker on "On this account" accounts, and removed and applied as a local ID filter on "Local only" accounts (above).
3. Gmail `from:me` is expanded to `from:(me OR <alias> …)` with the account's send-as aliases from `users.settings.sendAs`, because the Gmail API does not expand aliases ([Gmail API guide](https://developers.google.com/gmail/api/guides/filtering)).
4. On non-Gmail providers, an operator the provider cannot express is replaced by its nearest superset (below), never deleted.

**Translation for non-Gmail providers.** A translator maps the parsed query to Graph KQL, IMAP `SEARCH` keys and JMAP filters. **Relaxation rule:** an operator a provider cannot express is replaced on the server by its nearest superset, never deleted, and the exact operator is then applied locally to the results. `a AROUND n b` relaxes to `a AND b`; `category:` on IMAP relaxes to no constraint only when it is the whole query (otherwise it is dropped from that conjunct, which is the superset). The result set is never smaller than the true answer, and the extra rows are removed locally. A chip names what was relaxed: "`AROUND` relaxed to AND on Outlook, proximity applied by Fini".

**Parsing.** One parser produces an AST that every engine consumes: the Gmail path re-serialises it with only the documented rewrites, the translators map it, and the local engine compiles it to an FTS5 `MATCH` expression plus SQL conditions. A query that fails to parse is shown with the error position underlined and is never sent.

## Merging and paging across accounts

Each account pages on its own, so a merged list is only correct down to the oldest item that every contributing account has already returned. Fini shows rows only above that line.

- **Page size.** Each provider request asks for 50 threads (Gmail `threads.list` `maxResults=50`; Graph `$top=50`).
- **Watermark.** For each account that has answered and still has more pages, take the date of the oldest result it has returned. The watermark is the **newest** of those dates. Rows from all accounts are k-way merged by date, newest first, and only rows dated at or after the watermark are shown. An account that has returned its last page no longer limits the watermark.
- **Slow accounts.** An account that has not answered within 1 s is marked pending (a loading chip) and does not hold back the others (REQ-SRC-06). When its page arrives, its rows are merged into the shown range, and if its oldest returned row is newer than the bottom of the shown list, Fini fetches its next pages at once until it reaches the bottom of the list or is exhausted, so no gap is left.
- **Load more.** Scrolling to within 10 rows of the end, or activating the "Load more" row, fetches the next page from every account whose oldest returned date equals the watermark (the accounts holding the list back), and repeats until at least 25 new rows are shown or every account is exhausted.
- **Stable under the selection.** Rows that arrive late are inserted at their date position, but the selected row and the row under the pointer keep their screen position: the scroll offset is adjusted by the inserted height, and the selection never changes because results arrived. This is the same rule REQ-TRI-32 sets for reclassification.

## Local index design

**Engine.** One FTS5 virtual table, `message_fts`, with columns `subject`, `sender` (from address and display name), `recipients` (to, cc, bcc), `body` (text part, or HTML converted to text), `attachment_names` and `attachment_text`. It is an external-content table over the store's message rows, kept in step by triggers in the same transaction. Tokenizer `unicode61 remove_diacritics 2`, with `prefix='2 3'` so as-you-type prefix queries use the prefix index. Ranking is FTS5's `bm25()` with per-column weights, so subject and sender outrank body text: `bm25(message_fts, 10.0, 6.0, 3.0, 1.0, 4.0, 0.5)`. A second, small FTS5 table with the `trigram` tokenizer over subject and sender only gives substring matching for autocomplete ("voi" finds "Invoice"). Facets (counts by account, class, sender domain) are SQL `GROUP BY` over the joined result.

**What is indexed (content).** From, to, cc and bcc (addresses and display names), subject, body text, attachment file names, and from the Later milestone the text produced by the attachment extractor (`06-attachments.md` owns extraction; this file only indexes its output). `List-Id`, account, provider message and thread IDs, date, size and has-attachment are ordinary indexed columns of the store, not FTS columns.

**Mutable state.** Labels, read, starred, inbox membership, snooze and class are ordinary columns of the store, joined in the same SQL statement as the `MATCH`. A label change touches no FTS row.

**Where it lives.** Inside the SQLCipher database file (and its WAL), so it is encrypted with the store's key under SEC D2, removed by REQ-SEC-29's account wipe, and covered by its `VACUUM`. There is no separate index directory. It is derived data: `Rebuild search index` (Settings → Advanced) drops and repopulates the FTS tables in the background, with search falling back to provider-only until it completes.

**Thread-wide matching.** Gmail's web UI matches a query against a whole conversation; the API matches each message on its own ([Gmail API guide](https://developers.google.com/gmail/api/guides/filtering)). Once the local index exists, local search evaluates each positive term against all messages of a thread and returns a thread when every term matches some message in it (negated terms must match no message in it). Results from this path are marked "thread match" in the scope chips.

**Coverage.** The index covers what the store has cached. The sync window is set in `14-platform-architecture.md`; search shows the covered range in offline mode and when a query's date range falls outside it.

**Account removal.** Removing or revoking an account deletes its FTS rows in the same transaction that wipes its local data.

## Saved searches

Any query can be saved with a name. Saved searches appear in the sidebar under "Searches" with an unread count (rules below), are reachable from the command palette, and can be bound to a key (`09-keyboard-commands.md`). They are stored in Fini's settings, not as Gmail filters, because a saved search changes nothing in the mailbox and so does not conflict with VISION's "no local-only triage state" principle. A saved search can be pinned as a split in the inbox (as Superhuman's custom splits do). Agents can list and run saved searches over MCP as read-only views, under the same account and envelope rules as agent search (REQ-SRC-24).

**Unread counts for saved searches.** The count is of unread threads, matching the sidebar counts in REQ-TRI-28.

- **MVP (no local index).** For each account the saved search covers, Fini sends one `users.threads.list` with `q=<saved query> is:unread` and `maxResults=100` and sums the results across accounts. The count is exact up to 99; if the sum exceeds 99, or any account returns a `nextPageToken`, the sidebar shows "99+". `resultSizeEstimate` is never used, because Google documents it as an estimate. A count refreshes when a sync cycle brings changes to that account, when the user opens the saved search, and when Fini itself changes labels on a message in its results, but at most once every 5 minutes per saved search per account. Only the first 10 saved searches in sidebar order show a count; the rest show none until opened.
- **Quota budget.** `threads.list` costs 10 Gmail quota units, so 10 counted searches on one account cost at most 100 units per 5 minutes, a negligible share of Gmail's per-user rate limit (published in quota units per user per minute on the usage-limits page).
- **With the local index.** Counts come from the store, are exact (still shown as "99+" above 99), and update on every change, with no provider calls.

## Search UX

Modelled on Superhuman, where `/` opens search and common operators are shown beside the box ([Superhuman Help](https://help.superhuman.com/hc/en-us/articles/40183187164051-Search)), and on Linear's palette feel.

- **`/` opens search** from any list or the reader. The current view is remembered.
- **As you type**, local results update on every keystroke (once the index exists); provider results update 300 ms after the last keystroke, cancelling the previous request. No row is selected until `Return` or a click, so typing never opens a message or marks one read, and the list never shows the inbox's empty card for a query (D177).
- **Autocomplete** for operators (typing `fr` offers `from:`), for addresses after `from:`/`to:` (from contacts and recent senders, across accounts), for labels after `label:`, for accounts after `account:`, and for dates after `after:`/`before:` (accepting `yesterday`, `last week`, `march`, inserted as the date). Suggestions hang under the search field, clear of the toolbar and the list's tabs; each can be clicked, or chosen with `↑`/`↓` and `Return`; a click elsewhere closes them; with nothing to suggest there is no box (D177).
- **Recent searches** appear when the box is empty; `↑`/`↓` and `Return`, or a click, run one.
- **Results are a normal message list.** Every triage key (`E`, `S`, `U`, `J`/`K`) works on results. Each row shows its account marker.
- **Matched terms are highlighted** in result snippets and in the reader when a result is opened.
- **`Esc`**, from the box or from the results, closes search and returns to the view it was opened from with its tab, row and selection intact.
- **No results** says so and names the accounts searched, with Clear search; an account that failed is named as not searched (D177).
- **Find in thread** (`⌘F` in the reader) searches the open thread's text, including collapsed messages and quoted text, which it expands to show the match.
- **Scope chips** above the results show which accounts answered, which are still loading, which failed, and which engine (server, local) contributed. Above them sit tabs (All accounts, the account with the most results, Attachments), which filter the list, and the query's operators as chips with "+ operator"; once every account has answered without error, the scope chips give way to the results footer ("12 results · Gmail server search (3 accounts) + local index · 84 ms"), and they return while any account is loading or failed (D141).

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Query language | Gmail syntax plus `account:`, `class:`, `agent:` | A new Fini syntax: Patrick and Gmail already speak this one, and the main provider accepts it unchanged. Graph KQL as canonical: weaker than Gmail's and unfamiliar. |
| MVP engine | Provider-native, fanned out across accounts | Local index in MVP: VISION puts it later, and provider search gives full coverage on day one. |
| Local engine (D39, D60; replaces D9) | SQLite FTS5 inside the SQLCipher store | **tantivy plus a custom encrypted `Directory`.** Tantivy has no built-in encryption; its segments would hold every indexed body and address in plaintext, defeating SEC D2. Encryption is possible (Matrix's Seshat wraps tantivy's `MmapDirectory` with AES-CTR and HMAC-SHA256 under HKDF-derived keys), but it is a second crypto layer to write, key, audit and benchmark, a second store to keep consistent with SQLite, and a second thing to wipe. Tantivy's real advantages are built-in fuzzy (edit-distance) queries and faceting; the loss of fuzzy matching is accepted, and listed under Limitations. Against that: FTS5's `bm25()` takes per-column weights, so subject and sender can outrank body text (the earlier rejection was wrong on this point); FTS5's `trigram` tokenizer gives substring matching for autocomplete; faceting is SQL `GROUP BY` on the joined rows; and the index is encrypted, transactional and wiped with the store at no extra cost. VISION's sketch already says "SQLite+FTS". |
| Mutable state in index | Ordinary store columns joined in the same SQL statement | Storing labels in FTS columns: every label change rewrites the message's FTS row. |
| Paging across accounts | Watermark merge, 50 per page, late rows inserted without moving the selection | Merge whatever has arrived: rows below another account's unreturned range appear out of order, then jump. |
| Saved-search counts | One `threads.list` page per account, "99+" above 99, at most every 5 min, first 10 searches | `resultSizeEstimate`: an estimate. Full paging: unbounded quota for a badge. |
| Unsupported operators | Relax to the nearest superset on the server, apply exactly in Fini | Drop the operator: over-fetches and loses the other terms' constraint. |
| Saved searches | Fini settings | Gmail filters: they act on mail (apply labels, skip inbox) rather than just finding it. Labels: would create local-only meaning inside Gmail. |
| Merging online results | Local first, provider authoritative, de-duplicated | Provider only when online: slow as you type. Local only when indexed: misses mail outside the sync window. |

## Limitations and how they are overcome

- **Gmail API search has no thread-wide matching, and this is not mitigated for provider search.** Google's guide lists it as an API difference: `messages.list` and `threads.list` with `q` match each message on its own (`threads.list` returns the threads containing a matching message), so a query whose terms are spread across two messages of one thread returns nothing from the server ([Gmail API guide](https://developers.google.com/gmail/api/guides/filtering)). In the MVP this is an accepted limitation, stated in the search help. From the local-index milestone, local search matches thread-wide over cached mail (REQ-SRC-25).
- **Gmail API search does not expand aliases.** A `from:` search for a primary address misses mail sent from an alias (same guide). Mitigation: `from:me` is expanded to the account's send-as aliases from `users.settings.sendAs` (rewrite 3).
- **`q` cannot be used with the `gmail.metadata` scope** ([users.messages.list](https://developers.google.com/gmail/api/reference/rest/v1/users.messages/list)). Fini requests a scope that allows it (see `02-accounts-providers.md`).
- **Graph returns at most 1,000 results per `$search`**, sorted by date ([Microsoft Learn](https://learn.microsoft.com/en-us/graph/search-query-parameter)). Fini shows "showing newest 1,000" for that account and suggests narrowing with a date. A third-party guide reports `$search` cannot be combined with `$filter` or `$orderby` ([Nylas guide](https://cli.nylas.com/guides/microsoft-graph-mail-query)); Fini applies those parts locally.
- **Provider indexes are eventually consistent.** A message that arrived seconds ago may not appear in server results. The local index (once present) covers it; before then, Fini also matches the query against messages synced in the last five minutes.
- **The local index only knows cached mail.** The offline banner states the covered range; online, provider results fill the gap.
- **Translation to IMAP and Graph is lossy.** Unsupported operators are relaxed to a superset on the server, applied exactly by Fini, and shown as chips rather than silently ignored.
- **No typo-tolerant (edit-distance) matching locally.** FTS5 has none built in. Mitigation: prefix and trigram substring matching, and autocomplete on known senders and labels, cover most mistyped searches; provider search applies Gmail's own spelling handling when online.
- **`agent:` combined with a provider query can only check recent results.** The audit-log ID set is intersected with at most 10 provider pages per account. Mitigation: the chip says so, and `agent:` alone (or with the local index) is exact.

## Cross-file dependencies

This file depends on statements in files being revised elsewhere. They must say exactly the following, or the two files disagree.

**15-security-privacy.md (SEC)**

1. **D2 and REQ-SEC-06 (index encryption):** "The local search index is FTS5 tables inside the SQLCipher store; there is no separate index directory or file. Extracted attachment text is stored in the same database." SEC D2 already lists the "FTS index" inside SQLCipher; it must not mention tantivy or an index directory.
2. **REQ-SEC-29 (wipe):** "FTS index entries" means the account's rows in the FTS5 tables (including the trigram table), deleted in the wipe transaction and covered by its `VACUUM`. SEC already says this; keep it.
3. **REQ-SEC-25 and REQ-SEC-21:** MCP search (REQ-SRC-24) relies on both exactly as written: `client` accounts are invisible to MCP until a consent record listing the client exists, and every mail-derived string returned over MCP is enveloped.

**02-accounts-providers.md (PRV)**

1. The unified model names each provider's class marker for `class:` translation: Gmail `Fini/{Critical,Important,Notification,Marketing}` labels (searched as `label:fini-<x>`, with the 0.1.5 name `label:fini-class-<x>` alongside); for Graph, IMAP and JMAP the category or keyword name, or a statement that none exists.
2. Graph `$search` returns at most 1,000 results and cannot be combined with `$filter` or `$orderby`; the per-page size used here is `$top=50`.
3. Gmail search needs a scope other than `gmail.metadata` (already met by `gmail.modify`).

**Other files (not under revision now):** `12-settings.md` gains a "Rebuild search index" button in Advanced (REQ-SRC-18); `16-roadmap.md` places REQ-SRC-25 and the local index in the Later local-index milestone.

**Decisions:** D60, confirmed by D39, replaces D9 (tantivy) with FTS5 in SQLCipher. Any file that still names tantivy for the index follows D60.

## References

- Gmail API search and filtering: https://developers.google.com/gmail/api/guides/filtering
- Gmail users.messages.list: https://developers.google.com/gmail/api/reference/rest/v1/users.messages/list
- Gmail search operators: https://support.google.com/mail/answer/7190?hl=en
- Microsoft Graph $search: https://learn.microsoft.com/en-us/graph/search-query-parameter
- Graph mail query notes (third party): https://cli.nylas.com/guides/microsoft-graph-mail-query
- SQLite FTS5 (`bm25()` column weights, `trigram` tokenizer, external content tables): https://sqlite.org/fts5.html
- SQLCipher: https://www.zetetic.net/sqlcipher/
- tantivy (rejected): https://github.com/quickwit-oss/tantivy — Seshat's encrypted tantivy directory (precedent weighed): https://docs.rs/crate/seshat/4.3.0/source/src/index/encrypted_dir.rs
- Gmail users.threads.list: https://developers.google.com/gmail/api/reference/rest/v1/users.threads/list — Gmail usage limits (quota units): https://developers.google.com/gmail/api/reference/quota
- Superhuman search: https://help.superhuman.com/hc/en-us/articles/40183187164051-Search
- RFC 3501 (IMAP SEARCH): https://www.rfc-editor.org/rfc/rfc3501 — RFC 8621 (JMAP Mail): https://www.rfc-editor.org/rfc/rfc8621

## Requirements

- **REQ-SRC-01** `/` opens the search box from any message list or the reader, and `Esc` closes it and restores the previous view with its selection.
  Acceptance: From the inbox with the fifth row selected, `/` then `Esc` returns to the inbox with the fifth row still selected.
- **REQ-SRC-02** A query is sent to every connected account's provider in parallel and results are merged into one list ordered by date, each row marked with its account.
  Acceptance: With three test accounts each holding a message matching `subject:fini-test`, the search returns all three in date order with three different account markers.
- **REQ-SRC-03** For Gmail accounts, the `q` parameter is re-serialised from the parsed query with only the documented rewrites applied (removal of `account:` and `agent:`, `class:` translation, `from:me` alias expansion), and is otherwise identical to what the user typed.
  Acceptance: A request log for `from:xero.com has:attachment newer_than:30d account:deverge` shows `q=from:xero.com has:attachment newer_than:30d` sent only to the Deverge account; for `from:me class:critical` on an account with alias `pat@alias.example` it shows `q=from:(me OR pat@alias.example) label:fini-class-critical`.
- **REQ-SRC-04** `account:` and `agent:` are never sent to a provider (`account:` routes the query; `agent:` resolves to audit-log message IDs, fetched directly when the rest of the query is empty), and `class:` is sent only as its translation to the provider's class marker on accounts whose state storage is "On this account"; on "Local only" accounts (D16) `class:` is resolved from the local store and never sent.
  Acceptance: `class:critical` alone produces `q=label:fini-class-critical` on an "On this account" Gmail account; `agent:bob` alone sends no `q` and only batched `messages.get` for IDs in bob's audit entries; request logs for all three operators contain none of the operator names; results match a seeded store. With a "Local only" client Workspace account holding one message classed critical in the local store, `class:critical` returns that message, and the request log shows no `label:fini-class-*` query (and no `q` at all) sent to that account; `class:critical invoice` on the same account sends `q=invoice` with no class term and returns only the critical message among the results.
- **REQ-SRC-05** A failing account search shows an error chip with the reason and a retry action, while other accounts' results display normally.
  Acceptance: With one account's token revoked, a search shows results from the other accounts and an error chip for the revoked account naming the auth failure.
- **REQ-SRC-06** Results stream in as each account answers, and the first account's results appear without waiting for the slowest.
  Acceptance: With one account's responses delayed 3 s in a test proxy, the other accounts' results are visible within 1 s.
- **REQ-SRC-07** A query that does not parse is not sent, and the error position is underlined in the search box.
  Acceptance: Typing `from:(alice` shows an underline at the unclosed parenthesis and produces no network request.
- **REQ-SRC-08** For Microsoft Graph accounts the parsed query is translated to `$search` KQL, and an operator Graph cannot express is replaced on the server by its nearest superset (never deleted), applied exactly by Fini, and named in a chip.
  Acceptance: `subject:invoice AROUND 3 overdue` against a Graph test account sends `$search="subject:invoice AND overdue"`, shows a chip naming `AROUND` as relaxed, and drops server results where the two terms are more than 3 words apart.
- **REQ-SRC-09** Operator autocomplete offers only operators and values in the shipped operator file, which matches Google's documented operators, plus addresses after `from:`/`to:`, labels after `label:`, and accounts after `account:`.
  Acceptance: Typing `fr` offers `from:`; typing `has:` offers `attachment`, `drive`, `document`, `spreadsheet`, `presentation` and `youtube` and not `pdf`; typing `from:pat` offers addresses containing "pat" from all accounts; typing `label:` lists labels.
- **REQ-SRC-10** Recent searches (last 20) appear when the search box is empty and can be chosen with arrow keys and `Enter`.
  Acceptance: After running three searches, opening the empty box lists them newest first, and `↓ Enter` re-runs the second.
- **REQ-SRC-11** Search results support every triage and navigation key that the inbox supports.
  Reply, Reply all and Forward also work on a result that is not on this Mac. Until it has come from Gmail, Fini says "Downloading…", then opens one composer under that conversation. If the person goes on first, nothing opens. If it can't be had, Fini says "The original message could not be loaded." and nothing opens (D239).
  A triage command on such a result waits in the same way and runs once the conversation is here, also when the person has gone on. On several results it is one command with one undo: it runs on all of them, or on none when one can't be had (D240). If the conversation of a Send and Done can't be had, the reply is sent and the banner says "Fini couldn't mark the conversation you replied to as Done." (D268).
  Acceptance: In a result list, `J`, `K`, `E`, `S` and `U` behave as in the inbox, and `E` removes `INBOX` from the selected message on Gmail. On a result that never synced, `R` opens a reply to the people that message names, and `E` removes `INBOX` from its messages on Gmail.
- **REQ-SRC-12** Matched terms are highlighted in result snippets and in the reader when a result is opened.
  Acceptance: Searching `quarterly report` and opening a result highlights both words in the snippet and in the message body.
- **REQ-SRC-13** `⌘F` in the reader finds text within the open thread, including collapsed messages and quoted text, expanding them to show each match. A bar across the top of the open conversation holds the field, the count ("3 of 12"), previous, next and close. In the field `Enter` goes to the next match, `Shift-Enter` to the previous one and `Esc` closes the bar. The subject above the messages is not searched.
  Acceptance: In a thread where the term appears only in a collapsed earlier message's quote, `⌘F` finds it and expands that message and quote.
- **REQ-SRC-14** The local index is FTS5 tables inside the SQLCipher store, holding message content only; labels and flags are store columns joined in the same query.
  Acceptance: Changing a label on 1,000 indexed messages causes zero writes to the FTS tables (FTS row change counter unchanged), and `label:` queries reflect the change immediately.
- **REQ-SRC-15** When the local index exists, local results appear within 50 ms (p95) of each keystroke on an index of 500,000 messages.
  Acceptance: A benchmark replaying 200 typed queries against a 500,000-message synthetic index inside an encrypted SQLCipher store (encryption on) on an M1 reports p95 below 50 ms.
- **REQ-SRC-16** When online with a local index, local and provider results merge without duplicates, keyed on the provider message ID.
  Acceptance: A query matching 10 messages present both locally and on the server returns 10 rows, not 20.
- **REQ-SRC-17** When offline, search answers from the local index and shows a banner with the date from which mail is cached.
  Acceptance: With the network disabled, a query returns local results and the banner text includes the oldest cached message date.
- **REQ-SRC-18** The local index can be dropped and rebuilt from the store in the background, with provider-only search available during the rebuild.
  Acceptance: Running "Rebuild search index" drops the FTS tables and starts a rebuild with progress shown, searches during it return provider results, and after it completes local results return.
- **REQ-SRC-19** Removing or revoking an account deletes all of its documents from the local index.
  Acceptance: After removing a test account, a query for a phrase unique to that account's mail returns no results with the network disabled.
- **REQ-SRC-20** Any query can be saved with a name, appears in the sidebar with an unread-thread count, and is reachable from the command palette; in the MVP the count comes from one `threads.list` page of 100 per account, is exact up to 99 and shows "99+" above that, and refreshes at most every 5 minutes per saved search per account, for the first 10 saved searches only.
  Acceptance: Saving `from:github.com` as "GitHub" with 12 matching unread threads shows 12; with 150 shows "99+"; over 30 minutes of syncing the request log shows at most one `threads.list` per account per 5 minutes for it and no `resultSizeEstimate`-based count; the palette lists "GitHub".
- **REQ-SRC-21** A saved search can be pinned as an inbox split.
  Acceptance: Pinning the "GitHub" saved search shows a split tab in the inbox listing exactly its results.
- **REQ-SRC-22** Gmail `from:me` queries are expanded to include the account's send-as aliases.
  Acceptance: For an account with an alias, `from:me` returns a message sent from the alias that a plain `from:<primary>` Gmail API query misses.
- **REQ-SRC-23** Messages synced in the last five minutes are matched locally and merged into provider results, even before the local index exists.
  Acceptance: A message delivered 10 seconds before searching for its unique subject appears in the results on an MVP build with no local index.
- **REQ-SRC-24** Agents can run searches over MCP using the same query language, restricted to the accounts the client is scoped for, never including a `client` account without a consent record that lists the agent client (REQ-SEC-25), and with every subject, sender, snippet and header value in the results wrapped in the untrusted-content envelope (REQ-SEC-21).
  Acceptance: An MCP client scoped to one account runs `subject:fini-test` and receives only that account's match, and `account:` naming another account returns no results; a `client` account with no consent record never appears in results even when named with `account:`; each result's subject is inside an `<untrusted-email>` fence with `untrusted: true`.
- **REQ-SRC-25** (Milestone: Later, local index.) Local search matches thread-wide: a thread is returned when every positive term matches some message in it and no negated term matches any message in it.
  Acceptance: With the network disabled, in a cached thread where message 1 contains "contract" and message 2 contains "signed", `contract signed` returns that thread marked "thread match", and `contract -signed` does not.
- **REQ-SRC-26** Each provider search request asks for 50 threads per page, and merged results show only rows dated at or after the watermark: the newest of the oldest dates returned by each answered account that has more pages.
  Acceptance: With account A returning 50 rows down to 1 March and account B returning 50 rows down to 20 March (both with more pages), the list shows only rows dated 20 March or later, in date order.
- **REQ-SRC-27** "Load more" (or scrolling within 10 rows of the end) fetches the next page from the accounts whose oldest returned date equals the watermark, repeating until at least 25 new rows are shown or every account is exhausted.
  Acceptance: In the REQ-SRC-26 setup, Load more requests a page only from account B, and the list grows by at least 25 rows in date order with no duplicate.
- **REQ-SRC-28** Results that arrive after rows are shown never change the selection and never move the selected row or the row under the pointer on screen; a slow account's late rows are backfilled so the shown range has no gap.
  Acceptance: With one account delayed 3 s in a test proxy and the fourth row selected, the delayed results arrive and insert rows above it; the same message stays selected at the same screen position, and every delayed-account message dated within the shown range appears in it.
- **REQ-SRC-29** No search index content is stored outside the SQLCipher store, in plaintext or otherwise.
  Acceptance: After indexing a test account whose messages contain a unique subject, `strings -a` over every file in Fini's application-data directory (database, WAL and any other file) does not find that subject.
