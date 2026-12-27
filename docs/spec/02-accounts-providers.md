# 02 — Accounts and providers (PRV)

Status: draft for review, 2026-12-10. Source of truth: `docs/VISION.md`, `docs/GOAL-BRIEF.md`.

## Context

Patrick's mail lives in several Google accounts (personal Gmail, the Deverge Workspace, client Workspaces) and some Microsoft 365 tenants run by clients. The product promise is one inbox across all of them without friction. Fini has no server of its own, so every provider is reached directly from the desktop app, and every account authorises Fini with its own OAuth grant.

Providers do not share one model. Gmail has labels and threads. Microsoft Graph and IMAP have folders, and a message lives in exactly one. JMAP has mailboxes that behave like labels. Sync, identifiers, aliases and signatures differ too. This file decides which providers Fini supports and in what order, how each one authorises, how they map onto a single internal model, and how each one stays in sync.

### The honest call on "generic"

A fully generic client (any IMAP server, any OAuth provider, zero setup) is not achievable at Fini's quality bar, for three reasons:

1. **OAuth is per-provider, not generic.** Each provider needs its own registered client, its own scopes and its own consent rules. Google needs a client registered in Google Cloud; Microsoft needs an Entra app registration; Yahoo and AOL only issue OAuth clients to approved partners. The IETF work on OAuth for open public clients (`draft-ietf-mailmaint-oauth-public`, dynamic client registration) would fix this, but it is still a draft and only Fastmail and a few others implement it.
2. **Password IMAP is disappearing.** Google Workspace stopped accepting username-and-password sign-in for IMAP, SMTP and POP on 1 May 2025, apart from app passwords. Microsoft is switching off Basic auth for SMTP AUTH in Exchange Online by default at the end of December 2026.
3. **IMAP flattens the features Fini is built on.** Gmail over IMAP exposes labels as folders. That breaks "Done = remove `INBOX`" and the Important split, unless the client uses Gmail's `X-GM-*` extensions, and then it is no longer generic.

So Fini **tiers** its providers, ships **Google first**, and treats every other tier as additive. No tier may delay Tier 1.

| Tier | Provider | Transport | Auth | Ships in |
|---|---|---|---|---|
| 1 | Gmail and Google Workspace | Gmail REST API | OAuth 2.0 + PKCE, bring-your-own Google client | MVP |
| 2 | Microsoft 365 and Outlook.com | Microsoft Graph REST | OAuth 2.0 + PKCE, Entra public client | Milestone after MVP |
| 3a | Generic IMAP/SMTP (iCloud, Yahoo, AOL, self-hosted Dovecot/Postfix and similar) | IMAP4rev1/rev2 + SMTP submission | **App password only at launch** (D8); user-configured OAUTHBEARER/XOAUTH2 in a later milestone | Later |
| 3b | Fastmail and other JMAP hosts | JMAP (RFC 8620/8621) | Fastmail API token, or OAuth once Fini has a registered client | Later, opportunistic ("where cheap") |

Gmail is never reached over IMAP, even after Tier 3a ships: the REST API is strictly better for labels, threads and history.

**Tier 3a is app-password-only at launch.** No host that Tier 3a can reach offers OAuth to Fini today. Google and Microsoft 365 go through their native tiers (REQ-PRV-17). Yahoo and AOL issue OAuth clients only to approved partners. iCloud has no third-party OAuth. The hosts that do accept SASL `OAUTHBEARER` without a partner agreement are self-hosted servers (for example Dovecot with an `oauth2` passdb against the operator's own identity provider) and hosts that implement `draft-ietf-mailmaint-oauth-public`. Both are left to a later milestone, where the user enters the endpoints by hand (REQ-PRV-33). Fini does not promise OAuth for generic IMAP at launch.

## Decisions

### D1. Tier the providers; Gmail API first

- **Chosen:** Gmail REST API for v1, behind a `Provider` trait that Graph, IMAP and JMAP implement later.
- **Rejected: IMAP for everything, Gmail included.** It is one code path, but Gmail labels become folders, threads have to be rebuilt by the client, and IMAP needs the `https://mail.google.com/` scope, which is the broadest restricted scope Google has.
- **Rejected: a hosted sync service (like Superhuman or Spark).** It would let the server hold one OAuth client and push changes. It also makes Fini a server that stores restricted Gmail data, which needs an annual CASA assessment, and it breaks the "no server, no cloud" principle.

### D2. Bring-your-own Google OAuth client

- **Chosen:** each user creates a Google Cloud project, creates a "Desktop app" OAuth client, and pastes the client ID and secret into Fini. Fini ships step-by-step onboarding with deep links into the Cloud Console.
- **Why:** the scopes Fini needs (`gmail.modify`) are **restricted**. Any app that distributes one shared client to the public needs restricted-scope verification. If the data is stored on, or sent through, a server, the app also needs a yearly security assessment (CASA) by a Google-approved assessor. A personal project used by its own owner stays outside both.
- **Publishing status:** the user's project is set to **In production** and left unverified. In **Testing**, consent and refresh tokens expire seven days after consent, and the project is capped at 100 test users. In production and unverified, the user sees an "unverified app" warning screen once per grant. That project is also limited to 100 users, which is irrelevant for one person.
- **How many projects (decisions.md D41):** **one** Google Cloud project, user type **External**, set to **In production**, with **one** Desktop OAuth client. That client serves every Google account the user adds: personal Gmail, Deverge and each client Workspace. The client ID and secret are entered once and reused for every later Google account, with no further entry. In the Deverge Workspace, Patrick (as admin) marks this client ID **Trusted** in Admin console → Security → API controls, so Deverge users are never blocked. Each client Workspace admin does the same for the same client ID (Workspace and tenant admin blocking, below).
- **Optional hardening for Deverge:** a second project whose consent screen is **Internal** serves only users in that organisation. It skips the unverified warning, and its client cannot be used against any other domain. Fini supports a per-account client override for this, but onboarding does not ask for it. A single Internal project cannot serve personal Gmail or client Workspaces, which is why External is the default.
- **Rejected: Internal for Deverge plus External for everything else as the default.** It doubles the Cloud Console setup, the step where onboarding friction is highest, for the sake of one warning screen.
- **Rejected: a Fini-owned verified client.** It means verification, a CASA assessment, a yearly re-assessment and a published privacy policy. That cost only makes sense if Fini is distributed to the public, and that is not the v1 goal.
- **Rejected: Testing mode.** A weekly forced re-auth breaks the "fail visibly, never stall" principle every seven days.

### D3. Microsoft: one Fini-owned public client registration, with a BYO override

- **Chosen:** Fini ships one multi-tenant **public client** (no secret) registered in Entra, with delegated Graph scopes `Mail.ReadWrite`, `Mail.Send`, `MailboxSettings.Read`, `User.Read`, `offline_access`, and it accepts personal Microsoft accounts. Settings let a user swap in their own client ID.
- **Why:** Microsoft has no restricted-scope or CASA regime that matches Google's for delegated mail scopes. Whether a user can consent is decided by **their tenant's** user-consent policy. A public client holds no secret, so shipping it is safe.
- **Rejected: BYO-only for Microsoft.** It is consistent with Google, but registering an Entra app is harder for a non-admin than creating a Google project. A client tenant's admin would have to consent to an app the user made, which is no easier than consenting to Fini's.
- **Who owns the registration:** Deverge's tenant (decisions.md D3, posted 9747ffc4bef7).
- **What "unverified" means in practice:** Entra treats a user-consent request as risky when it is for a multi-tenant app with no verified publisher that asks for non-basic permissions. `Mail.ReadWrite` and `Mail.Send` are non-basic. Risk-based step-up consent (on by default) turns that request into an admin-consent requirement. Microsoft also recommends a tenant setting that allows user consent only for verified publishers and low-impact permissions. So an **unverified** Fini registration means that, in practice, **every client M365 account needs its tenant admin to consent**. Only Deverge (where Patrick is admin) and personal Microsoft accounts get through without that.
- **What removes this:** **publisher verification**. Deverge links its Microsoft AI Cloud Partner Program (formerly MPN) ID to the app registration, and its domain must match. The consent prompt then shows a verified publisher, and tenants whose policy allows user consent for verified publishers no longer step up. Verification is free. Assumed: Fini completes publisher verification before Tier 2 ships (decisions.md D40, posted 300c9320d2b1). Until it does, Tier 2 onboarding tells the user that client tenants will ask for admin approval (Limitations).

### D4. Poll, don't push, in v1

- **Chosen:** poll Gmail `history.list` every 30–60 s while the app runs, with a short interval when the window is focused. Poll the Graph `delta` per tracked folder every 60 s. Use IMAP `IDLE` on INBOX for Tier 3a.
- **Rejected: Gmail `users.watch` and Cloud Pub/Sub.** It works with a pull subscription and no public endpoint, but it adds a Pub/Sub topic, IAM grants and billing to every BYO project for a gain of a few seconds.
- **Rejected: Graph change notifications.** They need a public HTTPS webhook, which a desktop app does not have.

### D5. One internal model: labels are the superset

- **Chosen:** the internal model is label-shaped: a message has a set of mailbox memberships. Folder providers are the special case where that set has exactly one element. Triage verbs (`Done`, `Star`, `Important`) are defined on the internal model and translated per provider (table below).
- **Rejected: a folder-shaped model.** It cannot represent a Gmail message that is in `INBOX` and `Clients/Acme` at once without lying to Gmail.

| Fini verb | Gmail | Graph | IMAP | JMAP |
|---|---|---|---|---|
| Done | remove `INBOX` | move to Archive well-known folder | `MOVE` to `\Archive` special-use (RFC 6154), else configured folder | remove role `inbox`, add role `archive` |
| Star | toggle `STARRED` | `flag.flagStatus = flagged` | `\Flagged` | keyword `$flagged` |
| Important (provider signal, TRI stage 8 input only) | `IMPORTANT` label | `inferenceClassification = focused` or `importance = high` | none | none |
| Label | add/remove label | Graph categories (do not move the message) | IMAP keyword if `PERMANENTFLAGS` allows `\*`, else device-only local label (D7) | add/remove mailbox |
| Triage state record (snooze due times, Screener decisions) | hidden `fini/state` message (TRI) | one message in a hidden mail folder `Fini State` (`isHidden: true`) | one message in a `Fini/State` folder | one Email in a role-less `Fini State` mailbox |

On folder providers, Fini labels map to **Graph categories** or **IMAP keywords**, never to folder copies. So the message stays in one place on the server, and the provider's own apps see the label.

**Provider importance signals are not classification.** Gmail `IMPORTANT`, Graph `inferenceClassification` and Graph `importance` are passed to the triage pipeline in `03-inbox-triage.md` only as **stage 8** input (the last-resort default for otherwise unclassified mail). They never override stages 1–7, and PRV never maps them straight to the Important view.

### D6. Where the triage state record lives on each provider

- **Chosen (decisions.md D43):** each provider keeps TRI's state record on the server, so a second machine or a reinstall recovers it, as with Gmail. On Graph the record is one message in a mail folder that Fini creates with `isHidden: true`. On IMAP it is one message in a folder named `Fini/State` (or `Fini.State`, using the server's hierarchy delimiter). Fini replaces it with `APPEND` followed by expunging the old copy. On JMAP it is one Email in a mailbox with no role, named `Fini State`. The record's body is the same JSON as TRI's Gmail record.
- **Rejected: keeping it local on non-Gmail tiers.** That breaks the VISION rule against local-only triage state, and snoozes would be lost on reinstall.
- **Effect:** the IMAP and JMAP folders are visible in other clients, because neither protocol has hidden folders. Their names say what they are.

### D7. Device-only labels on IMAP servers without keywords (an exception to VISION)

- **Chosen (decisions.md D44, posted 9f8640e8e954):** when an IMAP server's `PERMANENTFLAGS` does not include `\*`, Fini labels and the class label cannot be stored on the server. Fini keeps them in the local store as **device-only** labels. This is a deliberate, marked exception to VISION's "No local-only triage state". Its effect: on such accounts, class and labels do not reach other devices or other clients, and are lost if the local store is wiped. Done and Star still go to the server (`MOVE`, `\Flagged`).
- The account's settings and every device-only label chip carry a "this device only" marker, so the exception is never silent.
- **Rejected: refusing labels on those accounts.** Classification would then not work at all for them, which is worse than not syncing it.

### D8. Tier 3a is app-password-only at launch

- **Chosen (decisions.md D42):** generic IMAP/SMTP authenticates with an app password (or a server password over TLS for self-hosted servers) at launch. User-configured OAuth (`OAUTHBEARER`/`XOAUTH2`) is a later milestone (REQ-PRV-33). See "The honest call on generic" for why no launch host needs it.
- **Rejected: shipping a generic OAuth path at launch.** No mainstream host it would work against takes OAuth from an unregistered client, so the path would be untested in practice.

## Unified data model

- **Account:** `account_id` (Fini UUID), provider kind, primary address, display name, colour, order, auth state, sync state, data-owner class (own or client; see SEC).
- **Mailbox:** `(account_id, provider_mailbox_id)`, kind (`system` or `user`), role (`inbox`, `sent`, `drafts`, `archive`, `trash`, `spam`, `starred`, `important`, or none), and shape (`label` or `folder`).
- **Thread:** `(account_id, provider_thread_id)`. Gmail `threadId`, Graph `conversationId`, JMAP `threadId`. IMAP has no thread ID, so Fini builds threads with the JWZ algorithm over `Message-ID`, `In-Reply-To` and `References`, and uses server `THREAD=REFERENCES` where offered.
- **Message:** `(account_id, provider_message_id)`, plus the RFC 5322 `Message-ID` for cross-account deduplication. Graph messages are requested with `Prefer: IdType="ImmutableId"` on every call, so a move does not change the ID. IMAP messages are keyed by `(mailbox, UIDVALIDITY, UID)`.
- **Unified threads are per account.** A message received in two accounts (cc'd to both) appears once per account, with a "also in <account>" marker found by `Message-ID`. Fini does not merge threads across accounts, because triage writes back to each provider separately.

## Sync per provider

| Provider | Initial | Incremental | Lost cursor |
|---|---|---|---|
| Gmail | `messages.list` (newest first, paged) + batched `messages.get` (metadata first, bodies on demand) | `history.list` from the stored `historyId` | `404` from `history.list` → resumable full sync |
| Graph | `messages/delta` per tracked folder | stored `@odata.deltaLink` per folder | `410 Gone` / `syncStateNotFound` → refetch that folder's delta from empty |
| IMAP | `SELECT`/`FETCH` by UID range, newest first | `CONDSTORE`/`QRESYNC` (RFC 7162) `CHANGEDSINCE` + `VANISHED`; `IDLE` (RFC 2177) on INBOX; poll other folders | `UIDVALIDITY` change → resync that folder |
| JMAP | `Email/query` + `Email/get` | `Email/changes`, `Mailbox/changes` from stored `state`; EventSource push where offered | `cannotCalculateChanges` → requery |

A Gmail `historyId` is normally valid for at least a week, and sometimes only for hours. So a laptop that was shut for a fortnight takes the full-sync path, and that path must be routine, resumable and visible. It must not be treated as an error.

## Re-authentication

Tokens die for ordinary reasons: the user changed their password, an admin revoked the grant, a Testing-mode project hit its seven-day expiry, a client's admin blocked the app, or Microsoft rotated a conditional-access policy. Fini shows each of these as an account state, never as a silent stall:

- `ok`: syncing normally.
- `needs_reauth`: the refresh failed with `invalid_grant` or an equivalent error, including Microsoft `AADSTS65001` on refresh (the consent grant was removed, and the user can usually consent again). The account's rows stay readable from the cache, queued writes are held (not dropped), and a banner offers one-key re-auth.
- `blocked_by_admin`: Google `admin_policy_enforced` or `access_denied` for an unconfigured app, or, during an interactive Microsoft sign-in, `AADSTS90094` or `AADSTS90095` or the "Need admin approval" page (the tenant requires admin consent), or `AADSTS53003` (blocked by Conditional Access). The banner explains who has to act and what to ask for, with the client ID ready to copy.
- `client_invalid`: the OAuth **client itself** is gone or disabled, so re-auth cannot help. The banner leads the user to restore or recreate the client, not to sign in again.
- `offline`: there is no network. This is not an auth problem, and Fini does not prompt.

### Error-to-state mapping

| Provider response | Cause | State | What the banner offers |
|---|---|---|---|
| Google `invalid_grant` | password change with Gmail scopes, user or admin revoked the grant, Testing-mode 7-day expiry, refresh token **unused for 6 months**, or the token was evicted by Google's limit of 100 live refresh tokens per account per client (the oldest goes silently) | `needs_reauth` | one-key re-auth (REQ-PRV-10) |
| Google `invalid_client`, `deleted_client` (Error 401), `unauthorized_client`, `disabled_client` | the BYO client was deleted (Google deletes OAuth clients inactive for 6 months, restorable in the Cloud Console for 30 days), disabled, or its secret was rotated | `client_invalid` | a link to the project's Credentials page with "Restore deleted client (within 30 days)", then "Enter a new client ID" for a recreated client. Re-auth is not offered |
| Google `admin_policy_enforced`, `access_denied` (Workspace app control) | Workspace admin blocks the client | `blocked_by_admin` | copy client ID, admin request text |
| Microsoft `invalid_grant` with `interaction_required` (for example `AADSTS50076` MFA required, `AADSTS50079` MFA enrolment required, `AADSTS50173` grant revoked by password change) | the user must interact | `needs_reauth` | one-key re-auth |
| Microsoft `invalid_grant` with `AADSTS65001` (`DelegationDoesNotExist`, "the user or administrator has not consented") on **refresh** | the consent grant was removed, by the user (account.live.com/consent, or My Apps for a work account) or by an admin | `needs_reauth` | one-key re-auth. The interactive `/authorize` asks for consent again, which the user can usually give. Only if that interactive attempt returns `AADSTS90094` or `AADSTS90095`, or lands on "Need admin approval", does the account move to `blocked_by_admin` |
| Microsoft `AADSTS90094`, `AADSTS90095`, or the "Need admin approval" page, during an **interactive** sign-in | the tenant does not allow user consent for these permissions, so an admin must consent (90095 is the admin consent workflow's "request approval" interrupt) | `blocked_by_admin` | admin consent workflow link, copy client ID |
| Microsoft `AADSTS53003` | blocked by Conditional Access | `blocked_by_admin` | names Conditional Access and the tenant admin; no retry |
| Microsoft `AADSTS700016` (application not found in the directory), `AADSTS7000112` (application disabled) | the Fini or BYO Entra app was deleted or disabled | `client_invalid` | for a BYO ID, "Enter a new client ID"; for Fini's own ID, "Update Fini" |

Fini keeps only one refresh token per account per client. A successful re-auth replaces the stored token and does not add a second, so Fini never uses up the 100-token limit itself. Because Fini exchanges tokens every few minutes while it runs, a client used daily never counts as inactive. The 6-month deletion threat applies to a machine left unused, and the `client_invalid` state covers it.

### Workspace and tenant admin blocking

- **Google Workspace:** an admin can block unconfigured third-party apps, or restrict the Gmail service so only apps marked **Trusted** can reach it. A BYO client in a client's Workspace then needs that admin to add the client ID as Trusted. The GOAL-BRIEF also requires the client's written consent (see SEC).
- **Microsoft Entra:** a tenant can turn off user consent, or allow it only for low-impact permissions and verified publishers. Risk-based step-up consent turns user consent for an unverified multi-tenant app into an admin-consent requirement (D3). The user then sees "Need admin approval", and if the tenant has the admin consent workflow switched on, they can send a request from the prompt.

### Sent copies on Tier 3a

SMTP submission does not file a Sent copy. After a successful submission, Fini `APPEND`s the sent message to the mailbox marked `\Sent` (RFC 6154 special-use), or to the configured Sent folder if none is marked. Some servers (iCloud, Fastmail's SMTP, and others) file a Sent copy themselves, and appending as well would duplicate it. An account therefore has a "Server saves sent mail" setting with three values: Detect (the default), Yes and No. In Detect mode, after the **first** send Fini searches `\Sent` for the message's `Message-ID` for up to 30 seconds. If it finds it, it sets Yes and does not append. If not, it appends and sets No. Every later send follows the stored value. Graph (`sendMail` saves to Sent Items) and the Gmail API file their own Sent copies, so this applies only to Tier 3a.

## Aliases and send-as

- **Gmail:** `users.settings.sendAs.list` returns every verified send-as address with its display name, reply-to and **HTML signature**. Fini imports these and refreshes them daily and on demand. An address with no display name takes the one it was last sent under, read from the From headers of recent sent mail (D183, REQ-SET-07); this needs no scope beyond `gmail.modify`. An alias's signature seeds Fini's own copy the first time the alias is seen; after that the signature is edited in Fini (D174), as HTML with Gmail's toolbar (D175).
- **Graph:** there is no documented API that lists send-as rights or returns Outlook signatures. Fini offers the primary address and lets the user add aliases and a signature by hand. A failed send-as (`ErrorSendAsDenied`) shows on the draft and the draft is kept.
- **IMAP/SMTP and JMAP:** aliases are added by hand (IMAP), or come from `Identity/get` (JMAP).
- A reply's default From is the address the original was sent to, if that address is an alias of the receiving account. Otherwise it is the account's primary address.

## Account colours and ordering

Each account has a colour and a position. The colour marks its rows in the unified list and its compose window. The position orders the sidebar, the account switcher, the `⌘1`…`⌘9` account filters (decisions.md D23) and the default From for a new message. Colours come from a fixed palette of eight tokens defined in `13-appearance.md`, each checked for contrast in light and dark modes.

## Provider trust boundaries (authentication headers)

PRV owns the per-provider data that decides which authentication verdict Fini trusts (decisions.md D48). `15-security-privacy.md` D4 and REQ-SEC-13 define the rule, and `04-reading-rendering.md` REQ-RDR-21 displays the result. Both read this table and hard-code no host names of their own. Headers are read top-down, the order in which hops prepend them. The **boundary hop** is the **topmost** `Received` header whose `by` host matches the provider's inbound edge. The provider's internal hops above it are skipped.

| Provider (tier) | Inbound boundary host (`Received: … by <host>`) | Internal hops above the boundary (skipped) | `Authentication-Results` `authserv-id` | Where the provider writes `Authentication-Results` | Provider ARC identity |
|---|---|---|---|---|---|
| Google: Gmail and Workspace (Tier 1) | `mx.google.com` | `Received: by 2002:…` (an IPv6 address, no host name), `X-Received: by 2002:…` | `mx.google.com` | Directly **below** the boundary hop, with only `Received-SPF` between them | `ARC-Authentication-Results` with `authserv-id` `mx.google.com` (`ARC-Seal` `d=google.com`) above the boundary hop: `i=1`, or the next instance after an upstream sealer |
| Microsoft 365 and Outlook.com (Tier 2) | any host under `.mail.protection.outlook.com` | `by *.prod.outlook.com`, `by *.outlook.office365.com` | none: Exchange Online omits it (an RFC 8601 deviation), so the header is found by position | **Above** the boundary hop, beside `Received-SPF` (`receiver=protection.outlook.com`); the topmost one there | `ARC-Authentication-Results: i=1; mx.microsoft.com 1` (`ARC-Seal` `d=microsoft.com`), trusted only above the boundary hop. Below it, the same identity was written by a sending Microsoft 365 tenant |
| Generic IMAP (Tier 3a) and JMAP (Tier 3b) | the account's configured receiving host (Settings → Accounts, "Receiving host for authentication results") | none defined | the same configured host | the topmost header with that `authserv-id` | none |

A provider that changes its edge host names breaks verdicts quietly, so this table is a single data file in the code (`fini-core`), covered by the captured-message fixtures of REQ-SEC-13.

## Limitations and how they are overcome

| Limitation | Effect | How Fini overcomes it |
|---|---|---|
| `gmail.modify` is a restricted scope | A shared, published client needs verification and CASA | Bring-your-own client (D2); Fini never sends Gmail data to a server it runs |
| Testing-mode tokens die after 7 days, and Google gives no documented signal of Testing mode in the token response | A weekly forced re-auth that Fini cannot detect at sign-in | An onboarding checklist step the user confirms ("Publishing status: In production"), plus an issue-time heuristic: a token lost within 8 days is reported as a likely Testing expiry (REQ-PRV-05) |
| Unverified Entra publisher; risk-based step-up consent | Every client M365 tenant needs admin consent | Publisher verification before Tier 2 (D3, decisions.md D40); until then, Tier 2 onboarding says so up front and `blocked_by_admin` carries the admin consent workflow link |
| Google deletes OAuth clients inactive for 6 months | Refresh fails with `deleted_client`, and re-auth cannot fix it | A `client_invalid` state that leads the user to restore the client within 30 days, or to enter a new one (REQ-PRV-30) |
| Google refresh tokens expire after 6 months unused; 100 live refresh tokens per account per client | A long-idle machine, or repeated re-consent, loses the grant | `needs_reauth`; Fini stores one refresh token per account per client and replaces it on re-auth |
| Personal Microsoft account access tokens are opaque (not JWTs) | Claims (`scp`, `appid`) cannot be read for outlook.com accounts | Scopes are checked from the token endpoint's `scope` field, and the client ID by a successful refresh against it (REQ-PRV-06, REQ-PRV-07) |
| Microsoft access tokens outlive a revoked grant (typically 60–90 minutes, unless CAE applies) | Revocation is noticed only at the next refresh or `401` | Revocation is measured from the provider's first rejection, not from the revoke click (REQ-PRV-09) |
| IMAP servers without keyword support | Labels and class cannot live on the server | Device-only labels, marked as such: a deliberate exception to VISION's "No local-only triage state". Class and labels do not reach other devices on those accounts (D7) |
| Tier 3a has no OAuth host at launch | Generic IMAP uses app passwords only | Said plainly (D8); user-configured OAuth comes later (REQ-PRV-33) |
| SMTP submission files no Sent copy, and some servers file one themselves | A missing or duplicated Sent copy | Append to `\Sent` unless the server is detected or set to save Sent (REQ-PRV-35) |
| Unverified warning screen | Looks alarming at sign-in | Onboarding shows a screenshot of the screen in advance and explains it is the user's own project |
| Client Workspace admins block unconfigured apps | Sign-in fails for client accounts | A `blocked_by_admin` state with a copyable client ID and an admin-request text |
| Entra tenants restrict user consent | "Need admin approval" | The same state, plus the admin consent workflow link |
| Graph has no signature or send-as list API | Signatures are not imported | Manual signatures per alias; send-as failures are shown on the draft |
| History and delta cursors expire | A full resync is needed | Full sync is resumable and runs in the background; the cache stays readable meanwhile |
| Yahoo/AOL OAuth needs partner approval; iCloud has no third-party OAuth | No OAuth for them | App password over IMAP/SMTP (Tier 3a), stored like a token |
| Exchange Online SMTP AUTH Basic is off by default from end of 2026 | App passwords fail for M365 SMTP | M365 always goes through Graph (Tier 2); Tier 3a never offers Basic auth for `*.office365.com` |
| Gmail API per-user quota: 6,000 units a minute since 1 May 2026, 20 per message, 60 with its source (more for older Cloud projects) | A first sync takes hours on a large mailbox, and bursts (bulk Done) can hit 429 | Batched `messages.batchModify` (up to 1,000 IDs per call), with exponential backoff and a visible "catching up" state |

## Requirements

- **REQ-PRV-01** Fini implements every provider behind one `Provider` trait in `fini-provider` (14 "Crate layout"; D120), and the UI, triage and MCP layers never call a provider crate directly.
  Acceptance: `cargo tree --depth 1` of `fini-app` and of `fini-mcp`, and a grep of their sources, show no direct dependency on `fini-gmail` or any other provider crate (`fini-imap`, `fini-graph`, `fini-jmap`); providers reach the app only through `fini-sync`, and `fini-mcp`'s full tree contains no provider crate (D120).
- **REQ-PRV-02** The MVP supports Gmail and Google Workspace accounts through the Gmail REST API only, and never opens an IMAP connection to Google.
  Acceptance: with two Gmail accounts connected, a packet capture over a full sync and triage session shows TLS connections to `gmail.googleapis.com` and `oauth2.googleapis.com` and none to `imap.gmail.com:993`.
- **REQ-PRV-03** Adding a Google account uses the user's own OAuth client (ID and desktop client secret); Fini ships no embedded Google client ID. The client comes from the first readable Google-downloaded client JSON at launch (`FINI_GOOGLE_CLIENT_JSON`, then `google-client.json` in the support directory, then the git-ignored `config/google-client.json` in the source tree), held in memory only, or else from the client step; a client entered in the client step overrides the file (D128).
  Acceptance: a string search of the release binary finds no `*.apps.googleusercontent.com` value; with no client file, the Add Google Account flow shows the client step and cannot be completed with the client ID field empty; with a client file and nothing stored, choosing Google goes straight to sign-in using the file's client and writes nothing to the `SecretStore`; a stored client then takes precedence over the file.
- **REQ-PRV-04** Google sign-in uses the authorization code flow with PKCE (S256) and a loopback redirect on `127.0.0.1` with an OS-assigned port (listener rules in REQ-SEC-35). The **base** grant requests the scopes `gmail.modify`, `openid` and `email` only. Optional features add scopes later in a second consent (REQ-PRV-31), never at first sign-in; the calendar's `calendar.events` and `calendar.calendarlist.readonly` are among them (D179, D182).
  Acceptance: the logged authorization URL for adding a Google account (with secrets redacted) contains `code_challenge_method=S256`, a `redirect_uri` of `http://127.0.0.1:<port>`, and a `scope` value with exactly those three scopes, with no optional scope such as `gmail.settings.basic`.
- **REQ-PRV-05** Google onboarding has a checklist step that the user must confirm, "Publishing status: In production", with a deep link to the Cloud Console Audience page, before the client ID is accepted. Fini records each refresh token's issue time, and reports an `invalid_grant` within 8 days of issue as a likely Testing-mode expiry. A `refresh_token_expires_in` field in the token response is used only as an extra signal, when it is present.
  Acceptance: the Add Google Account flow cannot pass the client step until the "In production" item is ticked, and the item links to the Audience page. With a token response that has no `refresh_token_expires_in` field, a simulated `invalid_grant` six days after issue shows the Testing-mode hint ("your project may be in Testing; set it to In production") in the re-auth banner. The same error 30 days after issue shows the plain re-auth banner without the hint.
- **REQ-PRV-06** Microsoft 365 and Outlook.com accounts connect through Microsoft Graph with delegated scopes `Mail.ReadWrite`, `Mail.Send`, `MailboxSettings.Read`, `User.Read` and `offline_access`, using a public client with PKCE and no client secret.
  Acceptance: a work account and a personal outlook.com account both complete sign-in. For each, the token endpoint response's `scope` field lists exactly the Graph scopes `Mail.ReadWrite`, `Mail.Send`, `MailboxSettings.Read` and `User.Read` (with or without the `https://graph.microsoft.com/` prefix, and without `offline_access`), and the response includes a `refresh_token`. Fini never decodes the access token for this check, because personal-account tokens are opaque; a claim-based check of `scp` runs only in the work-account test, as an extra.
- **REQ-PRV-07** Settings allow the Microsoft client ID to be replaced with a user-supplied Entra application ID per account.
  Acceptance: entering a different client ID and re-authenticating stores that ID with the account, and a refresh made by presenting only the entered `client_id` and the stored refresh token succeeds, while a refresh with the old ID is rejected (`AADSTS70000` or `invalid_grant`). This works the same for a work account and a personal account. For a work account the test also checks that the access token's `appid` claim equals the entered value.
- **REQ-PRV-08** A provider error meaning admin consent, an admin allow-list or a Conditional Access block is required moves the account to a `blocked_by_admin` state with an explanation, the client ID ready to copy, and the text of a request to send to the admin.
  Acceptance: simulated Google `admin_policy_enforced`, Microsoft `AADSTS90094` (on an interactive sign-in) and Microsoft `AADSTS53003` responses each show the `blocked_by_admin` banner with a Copy Client ID button (the 53003 banner names Conditional Access), and the account does not retry sign-in automatically.
- **REQ-PRV-09** A refresh failure of type `invalid_grant` (or the provider's equivalent) moves the account to `needs_reauth` within one sync cycle, and does not stall silently.
  Acceptance: the time is measured from the provider's **first rejection** of the token (a `401` from the API, or a failed refresh), not from the revoke click. Google: revoking the grant at myaccount.google.com makes the account show `needs_reauth` within 90 seconds, because Google rejects the access token at once. Microsoft: after the grant is removed, the harness forces expiry (it discards the cached access token, so the next call must refresh), and the account shows `needs_reauth` within one sync cycle (60 s) of the failed refresh. A simulated Microsoft refresh that returns `invalid_grant` with `AADSTS65001` shows `needs_reauth`, not `blocked_by_admin`. Re-auth from that state, where the interactive attempt then returns `AADSTS90094`, moves the account to `blocked_by_admin`. In every case the log has no unhandled error.
- **REQ-PRV-10** Re-authentication from `needs_reauth` takes one keystroke and keeps the local cache and every queued write. The command is `fini.reauth_account`. With the account banner focused (reached with `Ctrl-Tab`, Windows `F6`, from the list, or by clicking the banner; `Tab` in the list switches splits), `R` or `Enter` re-authenticates. `Shift-R` in the list or reader also re-authenticates the account whose banner is showing. Everywhere else `R` stays Reply (`fini.reply`). The command palette also offers "Re-authenticate <account>". `09-keyboard-commands.md` owns every binding (decisions.md D29, D75). The new tokens are installed only when the provider names this account's own address (Google's ID token, letter case ignored); otherwise nothing is changed and a banner says so.
  Acceptance: with three triage actions queued while in `needs_reauth`, focusing the banner with `Ctrl-Tab` and pressing `R`, then completing consent, applies all three to the provider, and no cached message is re-downloaded. Pressing `Shift-R` in the list starts the same auth flow without focusing the banner. With a message selected in the list and the banner visible but not focused, `R` opens a reply to that message and starts no auth flow. Signing in as another account, or with no account named, leaves the tokens as they were and shows a banner naming the address to choose; the account's own address in other letter case signs in.
- **REQ-PRV-11** Each account shows exactly one of the states `ok`, `syncing`, `full_resync`, `needs_reauth`, `blocked_by_admin`, `client_invalid` or `offline` in the sidebar, each state has its own visual treatment, and provider errors map to states as in the Error-to-state mapping table.
  Acceptance: forcing each state in a debug build shows a distinct icon and tooltip, and the screen reader label names the state.
- **REQ-PRV-12** Gmail incremental sync uses `users.history.list` from the stored `historyId`, polled every 30 seconds while the window is focused and every 60 seconds otherwise. A message the history says was deleted leaves Fini with that poll: the store with its cached files and raw source (one that another account shares stays), the lists and counts, search and its notification. The last message takes its conversation with it, and the cursor goes to the next one as after Done. Mail that is only missing from the store is not taken for deleted.
  Acceptance: a label added in Gmail web appears in Fini within 35 seconds with the window focused, and request logs show `history.list` calls at the configured intervals.
- **REQ-PRV-13** A `404` from `history.list` starts a resumable full sync. During it the cache stays readable and triage keeps working, and the account shows `full_resync` with progress. It lists all mail; what Fini holds and the list lacks may be deleted, so Fini then asks Gmail for each such message by its id, a few a second between two syncs. Only Gmail's "not found" for that message removes it, as in REQ-PRV-12; one that is there gets its labels brought up to date. Mail known to be in Trash or Spam, which the list leaves out, is not asked for while it still is. An answer that fails removes nothing and is asked for again after the next sync, also after a relaunch.
  Acceptance: with a stored `historyId` replaced by a value older than the retention window, the account enters `full_resync`, a quit and relaunch mid-way continues from the last completed page, and `E` on a cached message succeeds during the resync. A message deleted in Gmail meanwhile leaves the inbox, one moved to Trash meanwhile leaves it too, and one the list lacks though Gmail has it stays.
- **REQ-PRV-14** Graph incremental sync stores one `@odata.deltaLink` per tracked folder, and replays it every 60 seconds.
  Acceptance: moving a message between two tracked folders in Outlook on the web shows that move in Fini within 75 seconds, and the stored delta links change after each round.
- **REQ-PRV-15** Every Graph request that returns or addresses a message sends `Prefer: IdType="ImmutableId"`, so a message keeps its Fini identity when it moves folders.
  Acceptance: a message moved from Inbox to Archive in Outlook keeps the same `provider_message_id` in Fini's store, and the request log shows the header on every `/messages` call.
- **REQ-PRV-16** Tier 3a IMAP sync uses `QRESYNC` when the server advertises it, else `CONDSTORE`, else UID-range fetch with a flag rescan; it uses `IDLE` on INBOX when advertised, and treats a `UIDVALIDITY` change as a resync of that folder only.
  Acceptance: against Dovecot with QRESYNC enabled, the protocol log shows `SELECT ... (QRESYNC (...))`; against a server without either extension, flag changes still appear within one poll interval; changing `UIDVALIDITY` in a test server resyncs only that folder.
- **REQ-PRV-17** At launch, Tier 3a authenticates only with an app password (or a server password over TLS for a self-hosted server), stored in the `SecretStore`. It refuses hosts on the known OAuth-only list (Google, Microsoft 365), whose mail goes through the native providers.
  Acceptance: adding `imap.gmail.com` or `outlook.office365.com` as a generic IMAP account is refused with a message pointing to the native Gmail or Microsoft provider. Adding an iCloud account with an app-specific password syncs INBOX. The Add IMAP Account form has no OAuth option in a launch build.
- **REQ-PRV-18** Tier 3b JMAP accounts authenticate with a Fastmail API token supplied by the user, and sync with `Email/changes` and `Mailbox/changes` from the stored state strings.
  Acceptance: a Fastmail account added with an API token lists its mailboxes, and a keyword change made in Fastmail web appears in Fini within one poll interval.
- **REQ-PRV-19** The store models mailbox membership as a set per message, and records per account whether mailboxes are label-shaped or folder-shaped.
  Acceptance: a Gmail message carrying `INBOX` and two user labels has three membership rows; a Graph message has exactly one; a schema test enforces at most one membership for folder-shaped accounts.
- **REQ-PRV-20** Done, Star and Label translate to each provider's operation as given in the D5 mapping table, and a folder provider never gets a label as a copy of the message into another folder.
  Acceptance: an integration test per provider runs Done, Star and Label on one message and checks the provider-side state against the table; for Graph, Label produces a category and the message count of the account is unchanged.
- **REQ-PRV-21** Threads use the provider's thread ID where one exists; for IMAP, Fini builds threads with the JWZ algorithm over `Message-ID`, `In-Reply-To` and `References`.
  Acceptance: a fixture mailbox of 50 IMAP messages in 12 known conversations produces exactly 12 threads.
- **REQ-PRV-22** A message delivered to two connected accounts shows once per account, marked "also in <account>" by matching `Message-ID`, and triage on one copy does not change the other.
  Acceptance: a message sent to both a Gmail and a Workspace address shows two rows with the marker, and `E` on one row leaves the other in its inbox.
- **REQ-PRV-23** For Gmail accounts Fini imports every verified send-as address with its display name, reply-to and HTML signature from `users.settings.sendAs.list` when the account is added, daily, and from a Refresh button.
  Acceptance: a send-as alias with a signature created in Gmail settings appears in Fini's From menu with that signature after Refresh, with no restart.
- **REQ-PRV-24** A reply's default From address is the alias the original was addressed to when it belongs to the receiving account, and otherwise the account's primary address.
  Acceptance: replying to a message sent to `alias@domain` (a verified alias) pre-fills From with `alias@domain` and that alias's signature.
- **REQ-PRV-25** For Graph, IMAP and JMAP accounts, aliases and signatures can be added by hand, and a send rejected for lack of send-as rights keeps the draft and shows the provider's error on it.
  Acceptance: sending from an alias without SendAs rights on an M365 account leaves the draft in Drafts with an inline error containing `ErrorSendAsDenied`.
- **REQ-PRV-26** Each account has a colour from the eight-colour account palette and a position. Both can be changed in Settings → Accounts, and a new account gets the first unused colour.
  Acceptance: adding a third account assigns palette colour 3; changing it to colour 6 updates the list row marker and the sidebar dot at once and survives relaunch.
- **REQ-PRV-27** Account position sets the sidebar order, the account switcher order, the `⌘1`–`⌘9` shortcuts (decisions.md D23) and the default From for a new message (position 1).
  Acceptance: dragging account B above account A in Settings → Accounts means `⌘1` filters the current view to B and makes a new compose window default to B's primary address.
- **REQ-PRV-28** A 429 or `rateLimitExceeded` from any provider triggers exponential backoff with jitter. Fini uses batch operations (`messages.batchModify` up to 1,000 IDs) for bulk triage, and the account shows "catching up" rather than an error. Fini paces its own calls so that a 429 is the exception, not the signal (REQ-PRV-39). Each refusal in a row doubles the wait, from 1 s up to 60 s; calls refused together count once, and after a wait one call goes first and the others follow when it is answered. Nothing is lost or paid for twice: answers that came before the refusal are kept, and what was refused, a source or a message's attachment list included, is asked for again. New mail whose source was refused comes into the inbox with it, so it is never classified without it (REQ-PRV-41). A wait of up to 5 s during a sync keeps showing the sync's progress; "catching up" is for longer ones.
  Acceptance: marking 2,000 Gmail messages Done issues at most two `batchModify` calls, and a simulated 429 results in a retry after backoff with the operation completing and no error toast. A first sync of a provider that refuses every 97th call stores every message, having been answered once for each message's metadata and source.
- **REQ-PRV-29** The Add Account picker lists Google, Microsoft, Fastmail (JMAP) and Other (IMAP), and marks the providers that are not in the current build as unavailable rather than hiding them. After the provider's own sign-in and consent screens, the add-account flow shows at most one Fini screen (the account's name, colour and the Mine / client choice, with one confirm button) before the account starts syncing (REQ-USR-25, D126).
  Acceptance: in an MVP build, the picker shows four tiles with only Google enabled, and the others carry a "coming later" label. Adding a Google account against the mock provider, from the picker tile to the first synced row, shows exactly one Fini screen after the consent callback returns.
  Drawn as the onboarding frames draw it (D151): a list of four provider rows with number keys and "Continue with Google", then "Waiting for browser" while the provider's sign-in runs.
- **REQ-PRV-30** A Google `invalid_client`, `deleted_client`, `unauthorized_client` or `disabled_client`, or a Microsoft `AADSTS700016` or `AADSTS7000112`, on refresh or sign-in moves the account to `client_invalid`. The banner leads to restoring or replacing the client, and Fini does not start a re-auth flow.
  Acceptance: a simulated refresh response `{"error":"invalid_client"}` (and, separately, `deleted_client`) shows the client-recovery banner with "Restore deleted client" and "Enter a new client ID", pressing `R` with the banner focused opens no browser, and the log shows no repeated sign-in attempts over 10 minutes.
- **REQ-PRV-31** Optional features request extra Google scopes in a second consent only when the user turns the feature on, and each optional scope is off by default. The request names every scope the account should end up with (the base scopes, any optional scopes it already has, and the new ones), because Google does not support incremental authorization for installed apps (D182); the token response's `scope` says what was granted, and a later re-authentication asks for the same set. The optional scopes are `gmail.settings.basic`, for mirroring rules as Gmail filters (decisions.md D7, a post-MVP opt-in owned by `03-inbox-triage.md`), and, for the calendar (D178, D179, D182), `https://www.googleapis.com/auth/calendar.events` with `https://www.googleapis.com/auth/calendar.calendarlist.readonly`. The two calendar scopes are requested together, once per account, the first time the user answers an invite on that account or turns that account's calendar on, always after Fini's explanation sheet and never from an agent or a background task; one grant covers listing calendars, reading events and setting the user's own answer. A consent that comes back without `calendar.events` counts as declined, and one that comes back without `gmail.modify`, or for a different Google account, is refused; in each case the account's existing credentials are kept.
  Acceptance: on a fresh account the granted scopes are exactly the three base scopes. Turning on filter mirroring requests the base scopes plus `gmail.settings.basic`, and the resulting token response's `scope` lists the three base scopes plus `gmail.settings.basic`. Clicking Yes on a test invite on an account without the calendar grant shows the explanation sheet first, then an authorization URL whose `scope` is the base scopes plus the two calendar scopes, and the token response's `scope` lists them; a second account is still asked separately; a response without `calendar.events` sends no answer; re-authenticating a granted account asks for the calendar scopes again. Turning either feature off and choosing "Remove permission" re-grants the set without that scope.
- **REQ-PRV-32** One Google OAuth client ID and secret, entered once, serve every Google account the user adds. Later Google accounts reuse the stored client without asking for it again, and a per-account override exists for an optional Internal project.
  Acceptance: after adding a personal Gmail account with a client ID, adding a Workspace account and a second Gmail account shows no client ID field, and all three accounts' stored client references point to the same `SecretStore` item.
- **REQ-PRV-33** (Later milestone, not in the launch build.) Tier 3a can authenticate with SASL `OAUTHBEARER` (RFC 7628) or `XOAUTH2` against a host for which the user enters the authorization endpoint, token endpoint, client ID and scope, or which publishes them under `draft-ietf-mailmaint-oauth-public`. Authorization uses PKCE and the loopback redirect.
  Acceptance: against a Dovecot test server with an `oauth2` passdb backed by a test identity provider (for example Keycloak), entering that provider's endpoints, client ID and scope completes sign-in, the IMAP protocol log shows `AUTHENTICATE OAUTHBEARER` succeeding, and a wrong client ID fails with a visible error.
- **REQ-PRV-34** On Graph, IMAP and JMAP accounts, the triage state record is stored on the server as in D6: a message in a Graph mail folder created with `isHidden: true`, a message in an IMAP `Fini/State` folder, or an Email in a role-less JMAP `Fini State` mailbox.
  Acceptance: after snoozing a message on each provider and wiping the local store, a re-sync restores the snooze due time from the server record. The Graph folder does not appear in Outlook on the web's folder list.
- **REQ-PRV-35** After a successful Tier 3a SMTP submission, Fini appends the message to the `\Sent` special-use mailbox (RFC 6154), unless the account's "Server saves sent mail" setting is Yes, or the server was detected as saving Sent on the first send.
  Acceptance: on a Dovecot test server, one send yields exactly one copy in `\Sent`. On a test server configured to file submitted mail in Sent itself, the first send is detected (setting becomes Yes) and both the first and a second send leave exactly one copy each.
- **REQ-PRV-36** IMAP accounts whose server cannot store keywords keep Fini labels and class as device-only labels, and the UI marks each one "this device only".
  Acceptance: against a test server whose `PERMANENTFLAGS` lacks `\*`, applying a label stores it locally, shows the label chip with the "this device only" marker, and leaves the server's flags for that message unchanged.
- **REQ-PRV-37** Tier 2 onboarding states before sign-in that a client organisation's Microsoft 365 tenant may require its admin to approve Fini while the registration's publisher is unverified, and shows the verified-publisher status of the client ID in use.
  Acceptance: in a build whose Fini client ID has no verified publisher, the Add Microsoft Account screen shows the admin-approval notice and "Publisher: unverified". With a BYO client ID it shows the notice naming the user's own app.

- **REQ-PRV-38** The per-provider trust-boundary data (inbound boundary host, skipped internal hops, `authserv-id`, where `Authentication-Results` is written, and the provider's ARC identity) is defined once, as in "Provider trust boundaries", and the authentication-header parser in `15-security-privacy.md` REQ-SEC-13 and the display in `04-reading-rendering.md` REQ-RDR-21 read it from that single source.
  Acceptance: a code search finds the strings `mx.google.com`, `mail.protection.outlook.com` and `mx.microsoft.com` only in the trust-boundary data file and in test fixtures. Changing the Google boundary host in that file to a test value makes the Gmail fixture G1 of REQ-SEC-13 show "No provider verdict", and restoring it makes G1 show DMARC fail again.
- **REQ-PRV-39** Every Gmail API call an account makes, whether from sync, the reader, search, compose or attachments, draws its quota cost from one budget per account. Gmail allows a user 6,000 units a minute since 1 May 2026, and a `messages.get` costs 20 units for metadata and 60 for the whole message (`full` or `raw`); the other costs and their source are in `fini-gmail/src/pace.rs`. Over any minute all calls together stay under 95 % of the quota, sync under 85 % and a backfill under 80 %, so a message the user opens always has room. Calls the user is waiting on go first, also after a refusal, and are fetched beside a running sync pass, not after it; new mail goes ahead of a backfill. A 429 with `Retry-After` stops every call of the account for that long. After a refusal the budget shrinks to a little under what Gmail had let through and grows back by 5 % a minute, which carries a cost that is wrong in the table, and a second device on the same quota. Each `sync: cycle` log line reports the account's calls and quota units in the last minute (`api_calls_min`, `api_units_min`), for the Sync Activity window.
  Acceptance: a first sync of 3,000 messages, 600 of them in the inbox, against a provider that charges these costs and refuses what goes over 6,000 units in any 60 seconds is never refused, and meanwhile a source the user asks for comes in under 300 ms each time. With a provider that charges double, the sync still finishes, with at most three refusals a minute. After a scripted 429 with `Retry-After: 2`, the account's next call goes out no sooner than 1.9 s later.
- **REQ-PRV-40** Fini fetches each message's raw source at most once. Sync's DKIM/DMARC check (REQ-SEC-14), classification and the reader read the same copy, kept in the encrypted raw-source cache (`15-security-privacy.md`), and nothing stored is downloaded again. Sync fetches sources only for inbox mail; every other message's list row needs metadata only, and its source is fetched when the message is opened, ahead of any sync work. When that fetch fails, the reader says "This message could not be loaded", and the source is asked for again when the message is opened again, or, if the failure was the connection's and the message is still on screen, once the account has synced again, each automatic try waiting for twice as many syncs as the last. A message the provider no longer has is not asked for again. A search result's thread follows the same rules. Classification label writes coalesce into one `batchModify` per class wherever no message's changes would be reordered.
  Acceptance: syncing 200 new inbox messages from the fake provider fetches 200 sources, no message twice, and one more message fetches one more. 400 classification writes alternating between four classes plan as four `batchModify` calls, and Done, Undone, Done on one message still ends archived. A message opened offline says it could not be loaded, and shows its text after the account's next successful sync with nothing pressed; a deleted message is requested once, however often it is opened; a search result whose fetch fails is requested once per selection, not on every refresh.
- **REQ-PRV-41** Each message is classified once, when it arrives, and the class is stored with it as its `fini/class/*` label. At launch the inbox is built from the store: mail already held is hydrated with its stored class, with no network call, no label write and no notification. Classification runs again only when the rules change, never as a side effect of a launch.
  Acceptance: after 40 messages of four classes have synced and their class labels reached the provider, a relaunch with the sender memory that decided them forgotten makes no `messages.get` of any format, writes no label and posts no notification, and every message keeps its class.
- **REQ-PRV-42** A first sync loads the inbox, then the last 90 days, newest first, in pages of 50, with the rows and the progress showing every few seconds, so the account is usable within seconds. From then on new mail arrives through `history.list` at the normal poll interval, while older mail backfills at backfill priority (REQ-PRV-39) in pages of 100, metadata only, with no source download. Mail loaded by a first sync or a backfill is classified without the Screener and notifies no one. The account shows its progress, "Deverge: syncing 1,240 of 8,000", until every message is in (`10-window-layout.md` "First sync").
  Acceptance: a first sync of a 5,000-message mock mailbox with 200 inbox messages shows its first 50 inbox rows after at most 106 Gmail calls (labels, two profile reads, one list page, 50 metadata and 50 source gets, send-as). Run to the end it fetches each message's metadata once and sources for the 200 inbox messages only, and its progress counts up to 5,000 and then goes away. A message delivered while it backfills arrives within one poll interval as new mail.
- **REQ-PRV-43** Fini keeps the account's `labels.list` answer. Resolving or creating a label reads the kept list and lists again only for a name it does not hold; a label Fini creates joins the list, and a label id seen in `history.list` that the list does not know refreshes it.
  Acceptance: against the Gmail mock, resolving every existing user label three times makes no `labels.list` call after the first listing, and creating one new label makes one `labels.list` and one `labels.create`.

## Cross-file dependencies

- **`15-security-privacy.md` and `04-reading-rendering.md` (authentication headers):** both use the "Provider trust boundaries" table (decisions.md D48, REQ-PRV-38). 04's REQ-RDR-21 anchors on the boundary hop as defined there: the topmost `Received` by the provider's inbound edge host. For Microsoft the provider's header is above that hop, and for Google it is directly below it.

- **`03-inbox-triage.md` (filter mirroring):** mirroring rules as Gmail filters needs `gmail.settings.basic`. PRV allows that scope only as an optional, default-off scope requested in a second consent when the user turns mirroring on (REQ-PRV-31, decisions.md D7). TRI must describe mirroring as a post-MVP opt-in that triggers that consent, and must not assume the scope is present. The same holds for `calendar.events`: 06 and 10 ask for it only through the explanation sheet on first answer or when an account's calendar is turned on (D179).
- **`03-inbox-triage.md` (importance signals):** Gmail `IMPORTANT` and Graph `inferenceClassification`/`importance` reach TRI only as stage-8 input (D5). TRI's stage-8 rule is the single consumer.
- **`03-inbox-triage.md` (state record):** TRI's `fini/state` record has a home on every provider (D6, REQ-PRV-34, decisions.md D43). TRI's Limitations row should cite that, and should cite the device-only label exception for keyword-less IMAP servers (D7, decisions.md D44).
- **`09-keyboard-commands.md` (re-auth key):** under decisions.md D29, 09 owns every binding. 09 binds `fini.reauth_account` to `R` and `Enter` in the `Banner` context, reached with `Ctrl-Tab` (Windows `F6`) because `Tab` in the list switches splits, and to `Shift-R` in the `Mail` context (list and reader). `R` → `fini.reply` is unchanged in the List and Reader contexts, and the command is listed in the command palette (REQ-PRV-10, decisions.md D75).
- **`14-platform-architecture.md` (account states):** REQ-PLT-18's state names should map onto REQ-PRV-11 (`needs_reauth` = "auth expired"). PLT needs to add `blocked_by_admin` and `client_invalid`. Its "Re-authenticate (R)" prompt follows the focus rule in REQ-PRV-10.
- **`15-security-privacy.md`:** the OAuth loopback listener is governed by REQ-SEC-35. Token-at-rest scans search for exact issued token values, never prefixes, because personal Microsoft tokens are opaque (REQ-SEC-02).
- **`decisions.md`:** D3 (owner) and D40 (publisher verification), D41 (Google project layout), D42 (Tier 3a app passwords at launch), D43 (state record per provider), D44 (device-only labels).

## References

- Google, OAuth app publishing status, 100 test users and 7-day expiry in Testing: https://support.google.com/cloud/answer/15549945
- Google, production readiness overview: https://developers.google.com/identity/protocols/oauth2/production-readiness/overview
- Google, restricted scope verification: https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification
- Google, security assessment (CASA): https://support.google.com/cloud/answer/13465431
- Gmail API scopes (`gmail.modify` restricted): https://developers.google.com/workspace/gmail/api/auth/scopes
- Google Workspace user data policy: https://developers.google.com/gmail/api/policy
- Gmail sync guide (`history.list`, 404, full sync): https://developers.google.com/workspace/gmail/api/guides/sync
- `users.history.list`: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history/list
- Gmail API quota: https://developers.google.com/workspace/gmail/api/reference/quota
- Gmail `users.settings.sendAs`: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.settings.sendAs
- Workspace, control which third-party apps access data: https://support.google.com/a/answer/60757 and https://support.google.com/a/answer/13152743
- Workspace, transition from less secure apps to OAuth (1 May 2025): https://knowledge.workspace.google.com/admin/sync/transition-from-less-secure-apps-to-oauth and https://support.google.com/a/answer/6260879
- Microsoft Graph, incremental changes to messages: https://learn.microsoft.com/en-us/graph/delta-query-messages and https://learn.microsoft.com/en-us/graph/api/message-delta
- Microsoft Graph, immutable IDs: https://learn.microsoft.com/en-us/graph/outlook-immutable-id
- Microsoft Graph throttling: https://learn.microsoft.com/en-us/graph/throttling-limits
- Microsoft Entra, user and admin consent: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/user-admin-consent-overview
- Microsoft Entra, admin consent workflow: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/admin-consent-workflow-overview
- Microsoft, IMAP/POP/SMTP with OAuth (XOAUTH2, Outlook resource scopes): https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth
- Exchange Online SMTP AUTH Basic auth timeline (updated January 2026): https://techcommunity.microsoft.com/blog/Exchange/updated-exchange-online-smtp-auth-basic-authentication-deprecation-timeline/4489835
- Fastmail developer documentation (JMAP, API tokens, OAuth): https://fastmail.com/dev/ and https://www.fastmail.help/hc/en-us/articles/5254602856719
- IETF draft, OAuth profile for open public clients: https://datatracker.ietf.org/doc/draft-ietf-mailmaint-oauth-public/
- RFC 7162 (CONDSTORE/QRESYNC), RFC 2177 (IDLE), RFC 6851 (MOVE), RFC 6154 (special-use), RFC 7628 (OAUTHBEARER), RFC 8620/8621 (JMAP), RFC 7636 (PKCE), RFC 8252 (OAuth for native apps): https://www.rfc-editor.org/
- JWZ threading algorithm: https://www.jwz.org/doc/threading.html
- Google, OAuth 2.0 refresh token expiration (6 months unused, 100 tokens per account per client, password change): https://developers.google.com/identity/protocols/oauth2#expiration
- Google, OAuth 2.0 policies (deletion of OAuth clients unused for 6 months, 30-day restore): https://developers.google.com/identity/protocols/oauth2/policies and https://developers.googleblog.com/en/usability-and-safety-updates-to-google-auth-platform/
- Google, incremental authorization (`include_granted_scopes`; not supported for installed apps, D182): https://developers.google.com/identity/protocols/oauth2/native-app#incrementalAuth
- Microsoft, access tokens (clients treat them as opaque; Graph tokens are not for client validation): https://learn.microsoft.com/en-us/entra/identity-platform/access-tokens
- Microsoft, scopes and `offline_access`: https://learn.microsoft.com/en-us/entra/identity-platform/scopes-oidc
- Microsoft, risk-based step-up consent: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/configure-risk-based-step-up-consent
- Microsoft, publisher verification: https://learn.microsoft.com/en-us/entra/identity-platform/publisher-verification-overview
- Microsoft, AADSTS error codes (65001 `DelegationDoesNotExist`, 90094 and 90095 admin consent required): https://learn.microsoft.com/en-us/entra/identity-platform/reference-error-codes
- Microsoft, troubleshoot consent issues ("Need admin approval", user consent disabled): https://learn.microsoft.com/en-us/troubleshoot/entra/entra-id/app-integration/troubleshoot-consent-issues and https://learn.microsoft.com/en-us/archive/blogs/aaddevsup/receiving-aadsts90094-the-grant-requires-admin-permission
- Microsoft, continuous access evaluation (token lifetime after revoke): https://learn.microsoft.com/en-us/entra/identity/conditional-access/concept-continuous-access-evaluation
- Microsoft Graph, hidden mail folders (`isHidden`): https://learn.microsoft.com/en-us/graph/api/user-post-mailfolders
- Dovecot, OAuth2 authentication: https://doc.dovecot.org/main/core/config/auth/databases/oauth2.html
