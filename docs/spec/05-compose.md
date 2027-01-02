# 05 — Compose (CMP)

Writing mail in Fini: new messages, reply, reply-all, forward, drafts, signatures per alias, choosing the From address, send and undo-send, send-later, Markdown compose, quoting, attachments while composing, recipient autocomplete across accounts, and the review flow for drafts written by agents.

Related: every key binding is owned by `09-keyboard-commands.md` (KEY, decisions.md D29); keys quoted here are for readability and follow 09's table. Also compose window geometry in `10-window-layout.md` (WIN), attachment handling in depth in `06-attachments.md` (ATT), the MCP `create_draft` tool in `08-agents-mcp.md` (AGT), provider tiers in `02-accounts-providers.md` (PRV), signature and compose settings in `12-settings.md` (SET).

## Context

Patrick's mail is mostly machine mail. He keeps conversations in chat apps, so compose is used less often than triage. When he does write, it is usually a short reply to a person or to a business: an invoice query, a contract reply, a client message sent from the right alias. Compose therefore has to be:

- **Fast to start and fast to finish.** `R`, type, `Cmd-Enter`. No dialog, no format bar, no mouse.
- **Correct about identity.** He sends from several accounts (personal, Deverge, client Workspaces) and several aliases within them. Sending a client reply from his personal address is the worst common mistake an email client allows. The From address and its signature must come out right without him thinking about it.
- **Consistent with Gmail.** Apple Mail ignores Gmail signatures, which is one of the stated pain points. Fini uses the signature Gmail holds for each send-as alias. Drafts are Gmail drafts, so the Gmail iOS app sees them.
- **Safe with agents.** Agents may draft. Only a human, inside a compose view that shows the whole message, can send. VISION.md states this as a principle: Fini has no code path that lets an agent send.

v1 targets Gmail and Google Workspace through the Gmail API. Where Microsoft Graph, IMAP/SMTP or JMAP differ, this file states the equivalent (D9) so the `Provider` trait has the right shape from the start.

## Behaviour overview

| Action | Default surface | Key | Draft storage |
|---|---|---|---|
| New message | Compose window (separate GPUI window) | `C` | Provider draft |
| Reply | Inline, at the foot of the thread in the reader | `R` | Provider draft, in-thread |
| Reply all | Inline | `A` | Provider draft, in-thread |
| Forward | Inline | `F` | Provider draft, in-thread |
| Pop out an inline draft | Compose window | `Cmd-Shift-O` | Same draft, moved |
| Send | either | `Cmd-Enter` | Held for the undo window, then sent |
| Send and mark done | either | `Cmd-Shift-Enter` | as Send, plus Done on the thread |
| Send later *(Later)* | either | `Cmd-Shift-L` | Provider-dependent (see Limitations) |
| Discard draft | either | `Cmd-Shift-Delete` | Provider draft deleted; undoable (REQ-CMP-46) |
| Open an existing draft | inline if it replies into a thread, else window | `Enter` in Drafts | Provider draft (REQ-CMP-47) |
| `mailto:` link | Compose window | (system) | Provider draft once edited (REQ-CMP-50) |
| Review agent drafts | Agent Drafts view | `G A`, then `Enter` / `I` / `Delete` / `Shift-Delete` | Local queue until approved (D8) |

## Decisions

### D1. Inline reply, windowed new message

**Chosen:** replies and forwards open inline at the foot of the thread, so the message being answered stays visible above them. A new message opens in its own compose window, which can sit beside the main window, and several can be open at once. Any inline draft can be popped out into a window (`Cmd-Shift-O`).

The compose window follows the design frames compose-new-message-light and -dark (D144). Its title band shows "New message" (a reply or forward shows its subject) centred, with "Draft saved 9:52" at the right once the provider holds the draft ("Saving…" while a save is out). Under it are hairline-separated header rows: From as a pill with the account dot, To with recipients as name chips, a row naming the keys that show Cc and Bcc while they are hidden, and Subject. Then come the body, the signature captioned "Signature · <account> (from Gmail)", and the attachment chips. An action bar replaces the window footer: Send with its keys, Attach, Preview, and "Undo send: 10 s" at the right.

The inline reply follows the design frame compose-reply-inline (D145). It is a card at the foot of the thread, in the focus colour. While writing, one line reads "Reply to <name> · from <address>" with the pop-out key at its right, and the header rows return when recipients are being edited. Send and a key line sit under the body. When a reply opens, the reader scrolls its card into view, and the message being answered stays expanded above it.

Both composers edit the same way (D163). The caret blinks in the focused field. Tab and Shift-Tab move through From, To, Cc, Bcc (when shown), Subject and the body, and a click focuses any of them. Typed recipient text stays plain until a comma, Enter, Tab or leaving the field commits it as a token, and only then is it judged valid or invalid. The From list opens under its control and is chosen by keys or click and dismissed by Esc or an outside click. The inline reply's line keeps a close control, and Esc closes the reply keeping the draft. A compose window stays open on Esc (REQ-KEY-26). ⌘W or the window's close button closes it, keeping the draft, and focus returns to the window it came from.

**Rejected:**
- *Always a separate window (Apple Mail).* Each reply covers the thread it answers and adds a window to manage. It is slower for the short replies that make up most of Patrick's writing.
- *Always inline or modal over the reader (Superhuman).* While writing a new message you cannot look at another thread, which you often need to do (finding an invoice number, copying a link).

### D2. Markdown and plain text, converted to HTML; no rich-text editor in v1

**Chosen:** the body is edited as plain text with Markdown syntax (CommonMark plus the GFM extensions for tables, strikethrough and autolinks). At send it is converted to HTML with `pulldown-cmark`, styles are inlined, and the message goes out as `multipart/alternative`: a `text/plain` part carrying the Markdown source, which reads well as plain text, and a `text/html` part. A per-message *Plain text only* toggle sends just the text part. A preview (`Cmd-Opt-P`) shows the HTML exactly as it will be sent.

**Rejected:**
- *Rich-text (WYSIWYG) editor in GPUI.* GPUI has no mature rich-text editing component. Building one with selection, IME, undo, lists, links, paste-from-web sanitising and accessibility is a project of its own, and nothing in MVP needs it.
- *A `contenteditable` editor in WKWebView.* The reading-pane spike (RDR) already records that a WebView draws above GPUI and takes keyboard focus. The command palette could not cover the editor, and `Cmd-K` and the compose shortcuts would have to be routed back across the WebView boundary.
- *Plain text only.* Links and lists would arrive bare, and a reply into an HTML thread would look broken to the recipient.

### D3. Fini owns the signature, per alias (D174, D175, D183)

**Chosen** (D174, Patrick 2026-12-20, superseding the provider-owned rule): every From address of every account has one signature held by Fini, in `settings.json` (`compose.signatures[]`), and edited in Settings → Signatures & Compose as other mail clients do. For Gmail, the first time an alias is seen its `users.settings.sendAs` signature seeds Fini's copy; after that Fini's copy is the one used, and a later fetch never overwrites it. The aliases themselves are still fetched at account connect, at every launch and on *Refresh signatures*, so a new alias arrives with its Gmail signature as its starting point. Fini never writes a signature back to Gmail and asks for no extra OAuth scope. Alias and seed sources by provider:

| Provider | Alias source | Seed for Fini's signature (first sight only) |
|---|---|---|
| Gmail / Workspace | `users.settings.sendAs.list` | `sendAs.signature` (HTML), kept as HTML after sanitising, logo included (D175) |
| Microsoft Graph | primary address plus aliases and shared mailboxes the user adds in Settings | none: written in Settings. Graph exposes no signature API. |
| IMAP/SMTP | addresses the user adds in Settings | none: written in Settings |
| JMAP | `Identity/get` | `Identity.htmlSignature` / `textSignature` |

**The stored form** is sanitised HTML (D175, superseding D174's Markdown). A Gmail seed keeps its sendAs HTML verbatim after sanitising: tables, fonts, colours and its logo. Settings edits it WYSIWYG, with Gmail's signature toolbar, in a `contenteditable` WKWebView (the only WebView in Fini; the message body stays the Markdown editor, see the rejected option above). Images uploaded, picked, pasted or dropped there are stored as files under `Application Support/Fini/signature-images` and referenced as `fini-sig:<name>`, never as data URIs. **A remote image is downloaded once and kept the same way** (D183): when its row is seeded, when it is already there at launch, or when the signature is saved in Settings, Fini downloads it (PNG, JPEG, GIF or WebP, at most 1 MB, no cookies, no `Referer`), stores the file and rewrites the `src` to `fini-sig:`. If that fails the URL stays, one line is logged, and it is tried again at the next launch or save. Nothing else in compose, and nothing in the reader, downloads a signature's image. Every seeded, pasted, saved and sent signature passes the reader's sanitiser, widened only for signature styling (inline `style`, `font`, `align`, `img` width and height, image sources `https:`, `http:`, `cid:`, `fini-sig:`).

**Representation and placement** (all providers):

- **HTML part:** the alias's signature HTML, sanitised again, is inserted as `<div class="gmail_signature">`, preceded by `<br>`, after the body. Its stored images become `cid:` references to inline parts of `multipart/related` (inline disposition, no file name), so recipients see the logo and no attachment.
- **Plain part, and *Plain text only*:** the signature is converted to text (block elements, table cells and `<br>` become line breaks, links become `text <url>`, images become their `alt` text or nothing). No HTML tag ever reaches the `text/plain` part.
- **The `-- ` delimiter only when nothing follows the signature.** The RFC 3676 delimiter line `-- ` (dash, dash, space) precedes the plain-text signature only when the signature is the last thing in the part: a new message, or a reply or forward whose quote was removed before sending. When a quote or forwarded message follows the signature, there is **no** `-- ` line and no `--` line of any kind. This is decided at send, from what the message actually contains. The reason is that RFC 3676-aware readers treat everything after `-- ` as signature. Thunderbird greys that text out and drops it from the quote when the recipient replies (preference `mail.strip_sig_on_reply`, on by default; Mozilla bugs 142439, 201581 and 216678). A delimiter above the quote would therefore cost every Fini reply its quoted history in those clients. The HTML part never carries a `--` line.
- **Position in a reply or forward:** above the quoted text, directly after the body. The quote follows the signature. This is **not** Gmail's default: Gmail puts the signature below the quoted text and precedes it with a `--` line. Gmail offers the placement Fini uses only as an opt-in setting, *"Insert this signature before quoted text in replies and remove the '--' line that precedes it"*, which moves the signature above the quote and drops the delimiter in the same step, as Fini does. Fini puts it above because a reply is read top-first, and a signature under a long quote is buried.
- **In the editor:** a read-only block under the body, drawn as it is sent (logo included) in Gmail's signature font; in dark mode a signature with colours of its own sits on a light paper card, as the reader does (REQ-RDR-13). It can be **removed** for this message (the block's × or the palette command *Remove Signature*, undone with `Cmd-Z`), or **converted to text** (*Convert Signature to Text*), which inserts its plain-text form into the Markdown body where it can be edited for this message only. The alias's stored signature is never changed from compose; it is changed only in Settings.
- **Empty signature:** if the alias has no signature, nothing is inserted: no block, no `-- ` line, no extra blank lines.
- **Changing From** swaps the block for the new alias's signature (REQ-CMP-15). A signature that was removed or converted stays removed for that message.

**Rejected:**
- *Gmail's signature as the live source* (this decision's first form). Patrick's 0.1.17 dogfood showed no signature at all on his Gmail accounts, and he wants to set the signature in Fini, as other mail clients let him, rather than in Gmail's web settings (D174). The cost he accepts: a signature changed later in Gmail web does not reach Fini.
- *Writing Fini's signature back to Gmail.* It needs the `gmail.settings.basic` scope as well, which widens the consent screen (D174: never write back, no new scope).
- *Markdown limited to bold, italic and links* (D174's stored form). No logo, no fonts or colours, and a Gmail seed lost its formatting; Patrick wants parity with Gmail's editor (D175).
- *Images as `data:` URIs in `settings.json`.* They bloat the settings file and many clients block `data:` images in mail; files sent as `cid:` parts show everywhere (D175).

### D4. Drafts are provider drafts, autosaved

**Chosen:** every draft, inline or windowed, is a provider draft (Gmail `users.drafts`), created on the first keystroke and updated 2 seconds after typing stops, on blur, and on close. A draft started in Fini can be finished in the Gmail iOS app, and the reverse. Agent drafts are the one exception (D8).

**Lifecycle:**

- **Open.** A draft opened from Drafts (`Enter`), from a thread row's draft marker, or created elsewhere (Gmail web, Gmail iOS) resumes in the surface that matches it: a draft that replies into a thread (it has a provider thread id shared with other messages, or `In-Reply-To` matching a synced message) opens inline at the foot of that thread in the reader; any other draft opens in a compose window. If the draft is already open in some window, that window is focused instead of opening a second copy.
- **Discard** (`Cmd-Shift-Delete`, File › Discard Draft) closes the composer and deletes the provider draft (Gmail `drafts.delete`). Fini keeps the draft's MIME locally for as long as its entry stays on the undo stack, and a toast offers Undo; undo recreates the provider draft with the same content and reopens it where it was.
- **Move between accounts** (changing From to another account, REQ-CMP-13): the draft is recreated in the new account and deleted from the old one. A reply keeps `In-Reply-To` and `References`, so the recipients' clients still thread it, but it loses the provider thread id, because that thread does not exist in the other account. The composer shows a warning: "Sending from Deverge starts a new thread in Deverge's mailbox. Recipients will still see it in the same conversation."

**Rejected:** *local-only drafts that are uploaded at send.* They would break the "Gmail is the source of truth" principle and lose work if the Mac dies.

### D5. Undo-send is a local hold

**Chosen:** pressing Send puts the message into a local hold for the undo window (default 10 s; options Off, 5, 10, 20 and 30 s). The provider send call happens only when the hold expires. Undo within the window cancels the send and reopens the draft where it was.

**Durability.** A held message is not an in-memory timer. Pressing Send writes an Outbox entry to the local store (state `held`, the frozen MIME, the account, `release_at`), beside the window's thread; the toast appears once that write has ended (decisions.md D236). The hold is that entry. When the hold expires the entry moves to `sending`, the provider is asked once the store has that, and the entry is removed once the provider confirms. So:

- **Quit during a hold (`Cmd-Q`).** The quit confirmation that 14 REQ-PLT-12 shows while an outbox send is pending offers Cancel (the default button, D197), **Quit and Send at Next Launch** and **Send Now and Quit**. So Enter pressed by habit sends nothing. *Send Now and Quit* ends the hold early, sends, and waits up to 10 s for the provider before quitting; a message that cannot be sent in that time (offline, provider error) stays in the Outbox and is retried at next launch. *Quit and Send at Next Launch* leaves the entry `held`. While the Outbox cannot be saved, `Cmd-Q` and every other quit that Fini starts ask about each message that waits, in its hold or not, and offer **Quit and Keep as Draft** where that is possible (REQ-CMP-38, decisions.md D237).
- **Crash, force quit, or sleep during a hold.** On the next launch, or on wake, every `held` entry whose `release_at` has passed follows the overdue rule of L2: sent at once if it is no more than 15 minutes overdue, otherwise not sent automatically, and the user is asked to *Send now*, *Edit* or *Discard*. An entry whose `release_at` has not yet passed resumes its countdown with the toast.
- **One undo stack.** A send in its hold is an entry on the same undo stack as triage actions (03 REQ-TRI-25), so `U` (or `Cmd-Z` outside a text field) reverses the most recent action whatever its kind. If the user sends, then presses `E` on another thread, the first `U` restores that thread and leaves the send pending; a second `U`, while the hold lasts, cancels the send. When a hold expires its entry leaves the stack, because a sent message cannot be recalled.

**Rejected:**
- *Relying on Gmail's Undo Send.* It is a feature of the Gmail web UI. The API's `drafts.send` and `messages.send` send at once.
- *Holding in memory only.* A quit, crash or sleep during the hold either drops the message silently or sends it without the user knowing.
- *A separate undo key or stack for sends.* Two undo models for one `U` key; the user would have to know which one the last action belonged to.

### D6. From address is inferred, and always visible

**Chosen:** a reply is sent from the address the original was sent to, matched in order against `Delivered-To`, `To` and `Cc` across every alias of the receiving account. If none matches, the account's default send-as is used. A new message uses the account currently in focus. In the unified view it uses the *Default account for new mail* setting. The From field is always shown, coloured with the account colour (APP), and never hidden behind a disclosure.

**Replying to your own message.** When the original's `From` is one of the user's connected addresses (a follow-up from Sent, or a reply in a thread whose last message is the user's own), Fini does what Gmail does: Reply addresses the original's `To` (and Reply all adds its `Cc`), not the user, and From is that same address, not the result of the delivered-to match, which would otherwise match nothing or match the user.

**Rejected:** *always using the account default* (wrong alias on client mail); *asking every time* (slow, and people learn to click through it).

### D7. Quoted content passes through untouched

**Chosen:** a reply quotes the original's HTML byte for byte inside a Gmail-compatible `<div class="gmail_quote">` with an attribution line ("On {date}, {name} <{addr}> wrote:"). In the editor the quote is a single collapsed block that can be expanded to read, removed whole, or cut down to a selection: if text is selected in the reader when `R`, `A` or `F` is pressed, only that selection is quoted. The quoted HTML is not editable in v1.

**What travels with the quote:**

- **Inline images.** Every `cid:` part that the quoted HTML references is fetched from the original and attached to the reply or forward as an inline part of `multipart/related`, with its original `Content-ID`, so the quoted HTML stays byte-identical and the recipient sees the images. Parts the quote does not reference are not carried (a cut-down quote from a selection carries only what the selection references).
- **Plain-text originals.** If the original has no HTML part, the quote's HTML is its text, HTML-escaped, inside `<blockquote class="gmail_quote" style="white-space:pre-wrap">`. In the reply's `text/plain` part every quoted line is prefixed with `> `, whatever the original's format (for an HTML-only original, its text is derived the same way as the signature's).
- **Remote content.** The editor and the HTML preview render the quote under the same remote-content policy as the reader (RDR, 15 SEC): remote images stay blocked unless the user has allowed that sender or message, and tracking pixels never load. Sending does not change the quoted HTML; only Fini's own rendering is blocked.

**Rejected:**
- *Converting the quote to Markdown so it can be edited.* That loses the sender's formatting, and a converted quote misrepresents what they wrote.
- *Rewriting `cid:` references to data URLs.* Many clients block `data:` images, and it changes the quoted bytes.

### D8. Agent drafts are held in a local review queue

**Chosen:** a draft created through MCP `create_draft` goes into Fini's Agent Drafts queue in the local store. It does not become a Gmail draft. When a human approves it, it becomes an ordinary provider draft open in compose, and the human sends it from there with the normal keys. No send action exists in the queue itself.

**The queue, by keyboard** (bindings in 09's `AgentDrafts` context): `J`/`K` move between drafts; `Enter` **Approve** opens the draft as an ordinary provider draft in compose (the provider write happens only here, decisions.md D34); `I` **Edit** edits the draft in place, where it stays local and pending (09's `AgentDraftEdit` context: it has no Send binding, `Cmd-Enter` there sends nothing and shows "Approve first", and `Esc` keeps the edit and returns to the queue, where `Enter` approves); `Delete` or `#` **Discard** removes it; `Shift-Delete` **Reject** asks for an optional reason in a one-line field (`Enter` confirms, `Esc` cancels) and removes it. Approve is never `Cmd-Enter`, and `Cmd-Enter` does nothing in the queue.

**Outcomes** go back to the authoring agent as a `draft_reviewed` event (08 REQ-AGT-19, decisions.md D57, D81). Each agent draft produces **exactly one** event, and only at its terminal event. **Approve emits nothing**: it only writes the provider draft (D34), and the review stays open until the draft is sent, discarded or rejected.

| Terminal event | When it is emitted | Outcome |
|---|---|---|
| Send of the approved draft | when the provider accepts the send, after the undo-send hold (D5). An undone send emits nothing | `approved` if the sent body is the body the agent wrote; `edited` if it differs, whether changed with `I` in the queue or in compose after Approve |
| Discard, in the queue (`Delete`/`#`) or of the approved draft in compose (`Cmd-Shift-Delete`) | when the discard can no longer be undone (its entry leaves the undo stack, or Fini quits). An undone discard emits nothing | `discarded`, with no reason |
| Reject, in the queue (`Shift-Delete`, reason, `Enter`) | at once | `rejected`, carrying the reason if one was typed |

An approved draft that is sent or deleted in another client (Gmail web or iOS) ends its review when sync sees it. If it was sent, the outcome is `approved` or `edited` by the same body comparison. If it was deleted without a send, the outcome is `discarded`. An approved draft that is never sent or deleted keeps its review open, and no event is emitted. Discard and Reject in the queue leave nothing at the provider.

**Rejected:**
- *Writing agent drafts straight to Gmail drafts.* An unreviewed draft would then show in Gmail iOS beside the human's own drafts, where one tap sends it. That breaks "agents draft, humans send" in practice, even though it holds in the code.
- *An "Approve and send" button in the queue.* A send must happen where the whole message (recipients, From, body, attachments, quote) is in view.

### D9. One `Provider` draft-and-send shape, with per-provider equivalents

**Chosen:** the `Provider` trait exposes `create_draft`, `update_draft`, `delete_draft` and `send(draft, thread_ref) -> SentRef`, and each provider declares `sent_copy: ServerSaves | ClientAppends`. The undo-send hold, Outbox and retry are above the trait and identical for every provider.

| Provider | Draft create / update / delete | Send | Copy in Sent |
|---|---|---|---|
| Gmail / Workspace | `users.drafts.create` / `update` / `delete`, with `threadId` for replies | `users.drafts.send` (or `messages.send` with `threadId`) | Server saves it (`ServerSaves`) |
| Microsoft Graph | New: `POST /me/messages`. Reply / reply all / forward: `createReply` / `createReplyAll` / `createForward`, which create the draft in Drafts; update `PATCH /me/messages/{id}`; delete `DELETE` | `POST /me/messages/{id}/send` | Server saves it in Sent Items (`ServerSaves`) |
| IMAP/SMTP | `APPEND` to the Drafts mailbox (special-use `\Drafts`, RFC 6154) with the `\Draft` flag; an update appends the new version, then flags the old one `\Deleted` and `UID EXPUNGE`s it | SMTP submission (port 587 STARTTLS or 465) | Fini `APPEND`s the sent message to the `\Sent` mailbox with `\Seen`, then deletes the draft (`ClientAppends`). Servers known to save submitted mail themselves (Gmail IMAP, iCloud) are marked `ServerSaves` so no duplicate appears |
| JMAP | `Email/set` in the Drafts mailbox with the `$draft` keyword | `EmailSubmission/set` with `onSuccessUpdateEmail` moving it to Sent and removing `$draft` | Server, via that update (`ServerSaves`) |

**Rejected:** *a Gmail-shaped trait with other providers adapted later.* IMAP's client-side Sent copy and Graph's server-created reply drafts do not fit a `messages.send` shape, and retrofitting them would change the Outbox.

### D10. `mailto:` opens a prefilled compose window and never sends

**Chosen:** a `mailto:` URL (RFC 6068), delivered by the system once Fini is the default mail app (14 REQ-PLT-10), opens a compose window with To (the path plus any `to=`), Cc, Bcc, Subject and Body filled from the URL, percent-decoded. From is the *Default account for new mail*. `body` becomes the text above the signature. It is somebody else's text, so it is sent as the characters themselves: Markdown and HTML in it stay unformatted and load no picture, also after edits around it; what the user types beside it is Markdown as always. Line breaks in To, Cc, Bcc and Subject become spaces, and control characters and characters that reverse the reading order are dropped. A field that is not UTF-8 is left out, and a link over 100 KB is not opened. Other header fields (including `in-reply-to` and any attachment-like field) are ignored. Nothing is ever sent without a human pressing Send in that window.

**Rejected:** *honouring arbitrary headers from the URL.* RFC 6068 warns against it; a web page could set `From` or reply-threading headers.

## Limitations and how they are overcome

### L1. No rich-text editing in v1

**Limitation:** the user cannot make text bold with `Cmd-B` over a selection and see it change in place, and cannot edit the formatting of quoted HTML.

**Plan:**
1. **v1 (MVP):** Markdown with a live preview toggle. `Cmd-B`, `Cmd-I` and `Cmd-Shift-K` (link) wrap the selection in Markdown syntax, so the familiar keys still work.
2. **v1.x:** a *styled Markdown* editor. Markdown source stays the model, but the GPUI text input renders emphasis, headings, lists and links with inline styling (the Bear and Typora approach). This builds on the GPUI text element's highlight runs and needs no HTML editing.
3. **Later:** revisit true rich text if a GPUI rich-text crate matures, or if Blitz (chosen or rejected in the RDR spike) gains editing. The trigger to reopen this is a GPUI rich-text component with IME and undo support in production use.

### L2. Send-later needs something awake at the due time

**Limitation:** the Gmail API has no scheduled send. Gmail's own *Schedule send* is not exposed to API clients. A message scheduled in Fini can only go out if a Fini process with the account's token is running at the due time. Tokens live only in the macOS Keychain (VISION, Accounts and auth), so a cloud worker would mean moving a refresh token off the machine.

**How it is overcome, per provider:**
- **Microsoft Graph:** real server-side send-later. The message is sent with the MAPI deferred-send property (`PidTagDeferredSendTime`, Graph extended property `SystemTime 0x3FEF`). Exchange holds it, and the Mac can be off.
- **Gmail (Later milestone):** a background agent, `fini-sendd`, installed as a login item. It keeps running after the main window quits and sends due messages while the Mac is awake. Messages scheduled while the Mac sleeps go out on wake.
- **Overdue protection:** if a scheduled message is more than 15 minutes overdue when Fini next runs, it is not sent automatically. The user is asked to *Send now*, *Reschedule* or *Edit*. Sending a "Monday 9 am" message at 6 pm Tuesday without asking is worse than not sending it.
- **Not chosen for now:** a self-hosted always-on worker (for example a container on the user's own cloud account holding a copy of the refresh token). Recorded as an option if the always-on gap proves painful in daily use.
- The scheduling UI states the limitation in place: *"Gmail: sends when this Mac is awake. Graph: sends from the server."*

### L3. Graph and IMAP do not expose signatures or aliases

**Limitation:** there is no API to read Outlook roaming signatures, and listing aliases needs directory permissions Fini does not request.

**Overcome by:** Fini-held signatures and aliases for those accounts, edited in Settings → Signatures & Compose, with a one-time *Paste signature from Outlook* helper that sanitises pasted HTML.

### L4. Attachment size limits

**Limitation:** Gmail rejects messages above 25 MB once encoded.

**Overcome by:** compose measures the encoded size (base64 adds about 33%) as files are added and refuses to send over the limit, with a clear message. Offering a Drive or OneDrive link instead is specified in ATT.

### L5. GPUI text input has no spell checking

**Limitation:** GPUI's text input bridges to `NSTextInputClient` for IME, but it is not an `NSTextView`, so it gets no spell checking, autocorrect or grammar marks. Every macOS mail client underlines misspellings; their absence is a visible regression from Apple Mail and Superhuman.

**Plan:**
1. **macOS (MVP):** `fini-platform` calls `NSSpellChecker` through `objc2` (`checkSpellingOfString:startingAt:language:wrap:inSpellDocumentWithTag:wordCount:` and `guessesForWordRange:…`), with one spell-document tag per composer and automatic language detection. Checking runs off the main thread on the paragraph being edited, debounced 300 ms. Misspelt ranges are drawn as a red dotted underline with the text element's highlight runs; the context menu (right-click or `Ctrl`-click) lists up to five guesses, *Learn Spelling* and *Ignore Spelling*. `Cmd-;` moves to the next misspelling and `Cmd-:` shows the spelling panel, as in the Edit menu (MNU).
2. **Skipped ranges:** the quoted block, the signature block, Markdown code spans and blocks, URLs and email addresses.
3. **Windows:** the Windows Spelling Checking API (`ISpellCheckerFactory` / `ISpellChecker`, Windows 8 and later) behind the same `fini-platform` trait; `F7` moves to the next misspelling.
4. **Fallback** where neither is available (CI, tests): a Hunspell-compatible Rust dictionary crate behind the same trait.

## Requirements

### Surfaces

- **REQ-CMP-01** `R`, `A` and `F` on a selected or open thread open an inline reply, reply-all or forward composer at the foot of the thread in the reader, with the cursor in the body.
  Acceptance: With a thread open, pressing `R` shows the composer below the last message within 100 ms, and typed characters appear in its body with no click.
- **REQ-CMP-02** `C` opens a new message in its own compose window. Several compose windows can be open at once, each bound to its own draft.
  Acceptance: Pressing `C` three times opens three windows, and the Drafts view shows three distinct drafts once text has been typed in each.
- **REQ-CMP-03** `Cmd-Shift-O` in an inline composer moves that draft into a compose window without losing text, recipients, attachments or cursor position.
  Acceptance: After typing a body and adding a recipient and an attachment inline, `Cmd-Shift-O` shows a window with identical content, and the inline composer is gone.
- **REQ-CMP-04** Leaving a thread with an open inline draft keeps the draft and marks the thread row with a draft indicator, which stays through syncs until the draft is sent or discarded. A reply begun on another device marks its row too, from the next sync on. Beside the marker the row shows the name and text of the newest mail, and in Drafts those of the draft (decisions.md D244). Reopening the thread restores the composer. An open reply is only ever drawn under its own conversation (decisions.md D205). Going to another conversation, view or search closes it as `Esc` does; so does Done, or anything else the person does that takes the conversation out of the view, and Undo brings the conversation back with its marker. A reply that nobody typed in leaves no draft and no marker. When a sync takes the conversation out of the view, its row and its text stay until the reply is closed or sent; the sidebar does not count it. While an edit is saved nowhere yet (REQ-CMP-55), the reply, its conversation and the view stay, and Fini says why.
  Acceptance: Type in an inline reply, press `Esc` then `J`, then return to the thread: the row shows the draft marker and the composer reopens with the text intact. Type in one, click another conversation and press `R` there, then return and press `R`: the first text is there, once. Archive the conversation on another device while its reply is open: it stays on screen, typing goes into the reply, and `Cmd-Enter` sends it into that conversation.

### Reply, reply-all, forward

- **REQ-CMP-05** Replies set `In-Reply-To` and `References` according to RFC 5322 §3.6.4 and the provider thread id, so the sent message joins the original thread in both the sender's and the recipient's clients. If the original conversation was deleted for good meanwhile, the text stays, and the draft and the sent message stand on their own. The reply goes on in a compose window, which takes the keyboard only if the person was typing in the reply; what is typed meanwhile goes into the reply. What is answered or forwarded is the newest message that is not a draft (D241).
  Acceptance: A reply sent from Fini appears in the same thread in Gmail web, and its raw source shows `In-Reply-To` equal to the original `Message-ID`.
- **REQ-CMP-06** Reply-all sends to `Reply-To` (or else `From`) plus the original `To` and `Cc`, with duplicates removed, and leaves out every address that belongs to any connected account or alias. Reply takes `Reply-To` in the same way.
  `Reply-To` is only in the original's source (REQ-CMP-08), so To can still show `From` while that is awaited. It is changed then only if nobody changed To, Cc or Bcc and Send was not pressed, and the window says "Replies go to <address>." A `Reply-To` that is empty, cannot be read or names only the user's own addresses leaves `From`.
  Acceptance: Reply-all to a message sent to two of Patrick's aliases and one colleague addresses only the original sender and the colleague.
- **REQ-CMP-07** If the user received the original only as Bcc, reply-all shows a warning that replying to everyone reveals they were Bcc'd. Send needs a second `Cmd-Enter` to confirm.
  Acceptance: On a message where the user's address appears in no `To` or `Cc` header, `A` then `Cmd-Enter` shows the warning instead of sending, and a second `Cmd-Enter` sends.
- **REQ-CMP-08** Forward includes a "Forwarded message" header block (From, Date, Subject, To) and the original body, and attaches the original's attachments, each of which can be removed before send. The same holds however it is started. A file that the original's body does not show is attached, even if the original marks it as inline, and a body in several parts is quoted whole, in order.
  A reply or forward opens at once, and its original is read from the store away from the UI thread, or downloaded first; the composer says "Downloading…" meanwhile. The original then adds its quote, files and `References`, and From if nobody chose one, and the recipients that `Reply-To` asks for (REQ-CMP-06). It changes nothing the person did: text, cursor, selection, undo, recipients they changed, subject, and nothing after Send. Until it is there, Send says "The original message is still downloading.", and what is typed is kept on this Mac instead of in Gmail, as often (REQ-CMP-09). If this Mac cannot keep it, Gmail does.
  An original that cannot be had is never left out in silence, and its snippet is never quoted instead. The composer says "The original message could not be loaded.", the draft is saved to Gmail, and Send asks once: "The original message could not be loaded. Press ⌘↩ again to forward without its text and files.", or "… to reply without quoting it." If it comes later, the draft is completed. A draft in Gmail notes what it lacks in an `X-Fini-Original` header, read only from a draft and never sent (D219).
  Acceptance: Forwarding a message with two PDFs shows both as removable chips, and the recipient receives both files and the header block.

### Drafts

- **REQ-CMP-09** Drafts are stored as provider drafts. They are created on the first edit and saved 2 s after typing stops, on blur and on close. After a save that fails, Fini waits longer before each new try, at most 5 minutes; an edit, once typing has stopped for 2 s, Save or the account's return comes sooner, and a quit tries once more (decisions.md D225). Meanwhile the compose window says *Not saved to Gmail yet. Fini tries again.* in place of the time of the last save, and a reply in a mail window says it in its card (decisions.md D268). A draft that can't be built as a message stays on this Mac and says so; it is tried again after an edit, with Save and at the next start, and Gmail's draft stays as it was (D235).
  Acceptance: Type a reply and wait 3 s; the draft text appears in Gmail web Drafts with no further action in Fini.
- **REQ-CMP-10** A draft edited on another device updates in Fini on the next sync if Fini holds no unsaved local edits: all of it, recipients, quoted mail and files included, and a line in the composer says so. Fini looks at the list of drafts when an account connects and after each sync that worked, and downloads only a draft that is open here and changed. A draft stays open when its older message, or its whole conversation, leaves with a sync, and one that lost its conversation (REQ-CMP-05) is still the same draft. Before Fini saves a draft it looks whether Gmail still has the message its text is based on, and writes nothing over another one. If both changed, Fini keeps both versions: its own text is saved at once as a second draft, one per conflict, and a banner asks to choose one. The other version is deleted once Gmail has the chosen one, also after a quit in between; a delete that fails is tried again, and a version that changed again since the banner showed it is not deleted. Fini also looks before it deletes a draft, after a send or a discard for instance: one that changed on another device stays in Drafts, and the banner says so with the subject. It also says so when both versions of a draft without a window changed (decisions.md D268). If the draft is gone in Gmail, the text stays and is saved as a new draft, and a line says so (decisions.md D196). A version that Fini can't read is never taken for its own: it stays in Gmail as it is, whichever version is chosen, and the text here stays too (decisions.md D224). The composer then says "This draft was changed on another device, and Fini couldn't show that version. It is still in Gmail."; if both changed, the banner says "Changed on another device. Fini couldn't show that version." and has no *Use other* (decisions.md D234).
  Acceptance: Edit a draft in Gmail iOS while it is closed in Fini, and Fini shows the new text within one sync interval. Then open the draft in Fini, turn networking off, edit it in Fini; edit the same draft in Gmail iOS; turn Fini's networking back on: the banner appears and offers "Keep this" and "Use other", and choosing either leaves exactly that text in Gmail web Drafts.
  Also: add a Cc and a file to the draft on the phone; Fini shows both and keeps them at the next save. With the banner open, type on: Gmail has two drafts, and the phone's is unchanged. Quit with the banner open and start again: it still asks, and either answer leaves one draft. Change a draft on the phone and press Send in Fini: one message is sent, with the text on screen, and the phone's version is still in Drafts; the same for Discard, with nothing sent.

### Identity: From, aliases, signatures

- **REQ-CMP-11** A reply's From address defaults to the alias the original was delivered to, matched in order against `Delivered-To`, `To` and `Cc`, falling back to the account's default send-as.
  Acceptance: A message addressed to `billing@` (an alias of the Deverge account) gets a reply whose From is `billing@`, not the account's primary address.
- **REQ-CMP-12** The From field is always visible, shows the account colour, and lists every send-as address of every connected account. A message is sent as `"Name" <address>`, with the address's name from Settings → Accounts (REQ-SET-07, D183): a quoted string when the name is ASCII, RFC 2047 encoded words otherwise, and the address alone when it has no name. Names in To, Cc and Bcc are written the same way. An ASCII name too long for a line, or one that looks encoded already, is sent as encoded words too. The account's own label is never used as the name. `Cmd-Shift-M` focuses it for keyboard selection.
  Acceptance: `Cmd-Shift-M` opens a list containing all aliases from all accounts, grouped by account. Choosing one with arrows and `Enter` updates the field. With the name `Pat D'Example`, the sent message's raw source has `From: "Pat D'Example" <pat@example.com>`; `Zoë Example` arrives decoded as typed.
- **REQ-CMP-13** Changing From to an address in a different account moves the draft: it is created in the new account's drafts and deleted from the old one. A moved reply keeps `In-Reply-To` and `References`, drops the provider thread id, and the composer shows the new-thread warning (D4).
  Acceptance: After switching a reply's From from the personal account to the Deverge account, the draft exists only in Deverge's Gmail Drafts, its raw source still has the original `In-Reply-To`, and the warning "Sending from Deverge starts a new thread in Deverge's mailbox" is visible.
- **REQ-CMP-14** The signature appended for each From address is the one Fini holds for that alias (D174, D175). For a Gmail alias seen for the first time, at connect, at launch or on *Refresh signatures*, Fini's copy is seeded from its `users.settings.sendAs` signature; once seeded, a later fetch never replaces it, and Fini never writes it back to Gmail.
  Acceptance: A Gmail alias whose sendAs signature is `<b>Pat</b>` seeds Fini's signature `<b>Pat</b>` and a new draft from it shows Pat in bold; a seed with a remote logo is sent with that logo as an inline `cid:` part of `multipart/related`, with no file name and no remote `<img>` (D183), and the compose preview draws it; a logo that cannot be downloaded keeps its `<img src="https://…">`. After the signature is edited in Settings and the sendAs signature then changes and *Refresh signatures* runs, a new draft shows the Settings text, and no request to Gmail writes a signature.
- **REQ-CMP-15** Changing From replaces the current signature with the new address's signature and leaves the body text unchanged.
  Acceptance: Switching From between two aliases with different signatures swaps the signature block, and the typed body is identical before and after.
- **REQ-CMP-16** Settings → Signatures & Compose edits one signature for each From address of every account, Gmail included (D175): a WYSIWYG HTML editor with Gmail's toolbar (font, size, bold, italic, underline, text and highlight colour, link, align, numbered and bulleted lists, indent, outdent, remove formatting, undo, redo) and images by URL, file, paste or drop, resized Small, Medium, Large or Original; pasted rich HTML keeps its formatting after sanitising; each row shows the signature as it will be sent. On Graph and IMAP accounts the user adds the aliases themselves; for JMAP, identities come from `Identity/get` and seed their signatures once.
  Acceptance: In the editor every toolbar item changes the signature's HTML as Gmail's does, `⌘B` `⌘I` `⌘U` `⌘Z` and `⌘V` work, a pasted logo is saved as a file (not a `data:` URI) and pasted HTML loses its scripts and handlers but keeps its formatting; on an IMAP account an alias with a signature written there is selectable in From and a new draft from it shows that signature, logo included; the same editor changes a Gmail alias's signature.

### Body, Markdown, quoting

- **REQ-CMP-17** The body is edited as Markdown (CommonMark plus GFM tables, strikethrough and autolinks) and sent as `multipart/alternative`, with the Markdown source as `text/plain` and the rendered, style-inlined HTML as `text/html`. Unlike CommonMark, a line end inside a paragraph is a line break in the HTML part (decisions.md D266).
  Acceptance: Sending `**bold** and a [link](https://example.com)` delivers a message whose raw source has both parts, with a `<strong>` and an `<a href>` in the HTML part. Two lines with one Enter between them are two lines in the HTML part and in the preview.
- **REQ-CMP-18** `Cmd-Opt-P` toggles a preview of the message as it will be sent, rendered from its HTML part and read-only, including signature (its logo too, D175) and quote (D165). The *Plain text only* toggle sends only the `text/plain` part. If the preview can't be built, it says so (D235).
  Acceptance: With Plain text only on, the sent message's raw source has a single `text/plain` part and no HTML part.
- **REQ-CMP-19** `Cmd-B`, `Cmd-I` and `Cmd-Shift-K` in the body wrap the selection in Markdown bold, italic and link syntax.
  Acceptance: Selecting "word" and pressing `Cmd-B` changes the text to `**word**`.
- **REQ-CMP-20** Replies and forwards carry the original HTML unmodified inside a `gmail_quote` block, shown in the editor as one collapsed block. `Space` expands it, and `Delete` removes it when the block is focused.
  Acceptance: The quoted part of a sent reply is byte-identical to the original message's HTML body.
- **REQ-CMP-21** If text is selected in the reader when `R`, `A` or `F` is pressed, only that selection is quoted.
  Acceptance: Selecting one sentence of a long message and pressing `R` produces a quote block containing only that sentence.

### Attachments in compose

- **REQ-CMP-22** Files can be attached by dragging onto the composer, by `Cmd-Shift-A` (file picker) or by paste. Pasted images are inserted inline as `cid:` parts (RFC 2392) at the cursor, and other pasted files become attachments. A line break in pasted text, of any kind, is a line break in the message (D238).
  Acceptance: Pasting a screenshot shows it inline in the preview, and the recipient sees it inline rather than as a separate file.
- **REQ-CMP-23** Compose shows the running encoded size and blocks Send when it exceeds the provider limit (Gmail 25 MB), naming the limit and the current size.
  Acceptance: Attaching files totalling 20 MB raw (about 27 MB encoded) disables Send and shows "27 MB of 25 MB limit".
- **REQ-CMP-24** If the body or subject contains an attachment word ("attached", "attachment", "enclosed" in the UI language) and nothing is attached, Send asks for confirmation once.
  Acceptance: Sending "Please see attached" with no attachments shows the prompt, and `Cmd-Enter` again sends.

### Recipients

- **REQ-CMP-25** Recipient autocomplete draws on addresses from the headers of synced mail in all connected accounts. It ranks by how recently and how often the user has sent to an address, then received from it, and shows which account knows the contact.
  Acceptance: Typing "ka" lists a contact first if Patrick has sent to them most often, whichever account the mail was in, and the suggestion shows that account's colour.
- **REQ-CMP-26** Pasting a list of addresses (comma, semicolon or newline separated, RFC 5322 forms) turns them into recipient tokens. A name that holds a comma, a quote or another character with a meaning in a list is quoted in the field, so it stays one recipient; a reopened draft shows names decoded. An invalid address is shown in red and blocks Send.
  Acceptance: Pasting `a@x.com; "B" <b@y.com>, bad@` gives two valid tokens and one red token, and Send is disabled until the red token is fixed.
- **REQ-CMP-27** `Cmd-Shift-C` and `Cmd-Shift-B` reveal and focus the Cc and Bcc fields. They stay hidden when empty.
  Acceptance: A new message shows no Cc or Bcc rows, and `Cmd-Shift-B` shows the Bcc row with the cursor in it.

### Send, undo-send, outbox

- **REQ-CMP-28** `Cmd-Enter` sends the message after a local hold equal to the undo window (default 10 s; Off, 5, 10, 20 or 30 s). During the hold a toast counts down with an Undo action. The toast comes when the Outbox's file has the message, and the undo window runs in full from then (decisions.md D236). A message that can't be built is not sent, says so and stays as it is (D235).
  Acceptance: After `Cmd-Enter`, no message appears in Gmail Sent for 10 s, and the toast is visible for that time.
- **REQ-CMP-29** During the hold, Undo (`U`, or `Cmd-Z` outside a text field, or the toast's Undo) cancels the send when the send is the most recent entry on the undo stack, and reopens the draft with its content and cursor position unchanged. The message is then out of the Outbox's file too; the window waits for that at most 1 s (decisions.md D236). After a start, Undo and the Outbox's *Edit* give back the whole message, as a text to be saved (decisions.md D228). If only its words could be read, the composer says "Fini could bring back only the words of this message. Check its attachments and quoted text before you send it." until the message is sent or discarded (decisions.md D234). In a text field `Cmd-Z` undoes typing (09 REQ-KEY-25).
  Acceptance: Pressing `U` 3 s after Send reopens the composer, and nothing ever reaches the recipient.
- **REQ-CMP-30** `Cmd-Shift-Enter` sends and marks the thread Done (removes `INBOX`) once the send completes. Undo reverses both.
  Acceptance: After Send-and-Done the thread leaves the inbox. Undo within the window restores the thread to the inbox and reopens the draft.
- **REQ-CMP-31** A send that fails, or that is attempted offline, stays in a visible Outbox with the provider's error text. It retries with backoff when connectivity returns and is never silently dropped. A failed send never stops later tries: each message keeps its own backoff, at most 15 minutes, and an account that can be reached again makes its waiting messages due at once, also after a relaunch or sleep. Only the user's *Go Offline* holds sending back, and then nothing is sent, *Send now* included, until *Go Online*. "Offline — will send" shows only while the user is offline by choice or the account cannot be reached. Before a message is tried again Fini looks for it in the provider's Sent, by Message-ID, or by Date and Subject where the provider wrote its own ID, and does not send it if it is there; if Sent cannot be read, the message waits. When a try ends without an answer that says what became of the message, the Outbox says "Not sure this was sent. Fini will check Sent before trying again." Fini then waits at least 60 seconds from the end of that try before it looks in Sent, also after *Send now*, *Go Online*, the account's return and a relaunch. *Edit*, *Discard*, a waiting update and the account's removal say that the message may already have gone, *Discard* and the removal with its subject in the banner (decisions.md D268). "Could not reach Gmail" shows only when no connection came about. Each press of Send gives the message its own Message-ID, which its retries keep. Removing an account deletes its waiting messages, after the question before it has said how many there are (REQ-SEC-29). One that is already on its way to the provider is not stopped; if the provider then answers with an error, or not at all, it is deleted too. The banner says it was not sent only when the error proves that; otherwise it says that the message may have been sent, and to check Sent. A message is only ever sent through the account it was written in. One that was waiting when Fini started is not sent if its account is not in Settings, or if its From is none of that account's addresses and aliases: it says so and offers *Edit* and *Discard*. After *Edit* it is saved and sent nowhere until the person chooses a From address. If the last save of the Outbox failed, Fini saves it again when it ends, before it saves the drafts. An Outbox without a message that cannot be written has no file: Fini deletes it (decisions.md D222). If the Outbox cannot be written while its file is out of date, Fini marks the file, and the next start asks about each message in it: "“Subject” may already have been sent." with *Discard*, *Edit* and *Send now*, and *Send now* looks in Sent first (decisions.md D223). The person is asked the same when Fini can't look for the message in Sent (decisions.md D224).
  The Outbox is one file on this Mac, `outbox-2.json`, for this user only (decisions.md D221). If part of it cannot be read, the file is set aside, not deleted, the messages that can be read stay in the Outbox, and the banner says so. If the disk or a permission keeps Fini from reading it, or it cannot be set aside, Fini leaves it alone, sends nothing from it, says so and tries again at the next start. A file that cannot be read is never taken for an empty Outbox and never written over. The `outbox.json` of an earlier version is taken over once, and each message in it is sent as it was written. Where Fini cannot tell whether a message has gone, because an earlier version ran in between or the file is damaged while the earlier one is still there, nothing goes by itself: it asks "“Subject” may already have been sent." with *Discard*, *Edit* and *Send now*, and *Send now* looks in Sent first. While the Outbox cannot be saved, the banner says "Could not save the Outbox." until it can or until a click.
  Acceptance: With networking off, a sent message appears in Outbox marked "Offline — will send". Turning networking on delivers it, and Outbox empties. When the provider accepts a message and its reply is lost, or it stays silent until Fini's limit (REQ-PRV-44), nothing looks in Sent or sends for 60 seconds, and exactly one copy exists after the retry. With one damaged entry of three in the Outbox's file, the other two are sent, the file is beside it under another name with the same bytes, and the banner says so. With a file that cannot be opened, nothing of it is sent and it stays as it is; once it can be opened, the next start sends each message once. An `outbox.json` with a held, a queued and an overdue message is sent byte for byte, and cut off at any step no message goes out twice.
- **REQ-CMP-32** *(Later)* `Cmd-Shift-L` schedules a send for a chosen time. Graph accounts use server-side deferred delivery. Gmail accounts are sent by the `fini-sendd` login-item agent, and the picker states which applies.
  Acceptance: Scheduling on a Graph account, then quitting Fini and sleeping the Mac, still delivers on time. The Gmail picker shows "sends when this Mac is awake".
- **REQ-CMP-33** *(Later)* A Gmail scheduled message more than 15 minutes overdue is not sent automatically. The user is offered Send now, Reschedule or Edit.
  Acceptance: Schedule a message, keep the Mac asleep 30 minutes past the time, then wake it: the prompt appears and nothing has been sent.

### Agent drafts

- **REQ-CMP-34** Drafts created through MCP `create_draft` go to the local Agent Drafts queue (`G A`), not to provider drafts; the provider write happens only on Approve (decisions.md D34). Each entry shows the agent's name, the thread, the recipients and the full rendered body.
  Acceptance: After an MCP client creates a draft, it appears in Agent Drafts with the agent name, and it is absent from Gmail web Drafts.
- **REQ-CMP-35** The Agent Drafts queue offers Approve (opens the draft as an ordinary provider draft in compose), Edit, Discard and Reject with an optional reason, and has no send action. Sending happens only from compose, by a human key or click.
  Acceptance: No control in the Agent Drafts view sends mail, and `Cmd-Enter` there does nothing. After Approve the draft is in Gmail Drafts and in a composer.
- **REQ-CMP-36** In an agent draft, any recipient not present in the original thread's headers is highlighted, and Approve asks for confirmation of those recipients.
  Acceptance: An agent draft replying to a thread between A and B but addressed to C shows C highlighted, and Approve displays "C was not in this thread".
- **REQ-CMP-37** An agent cannot set a From address outside the account that owns the thread. Fini chooses From by the same rule as for human replies.
  Acceptance: An MCP `create_draft` naming a From address from another account is stored with the inferred From of the owning account, and the audit log records the override.

### Undo-send durability

- **REQ-CMP-38** A message in its undo-send hold is persisted in the local store as an Outbox entry before the countdown toast appears. If the disk has not answered after 10 s, the toast appears without it. The provider is asked only after the store has answered that the message is on its way, or that this could not be saved and the store can't list it as waiting (decisions.md D236). `Cmd-Q` during a hold shows the quit confirmation with Cancel (default, D197), *Quit and Send at Next Launch* and *Send Now and Quit*. The confirmation closes, and Fini stays open, when the last message it is about has gone or was taken back. While the last save of the Outbox failed or has no answer, every quit that Fini starts shows it for every waiting message: held, queued, sending or overdue. *Quit and Send at Next Launch* is then not offered. If each message can open as a draft at the next launch, the confirmation says "Fini could not save its Outbox. A message that has not gone when Fini closes will not be sent. It opens as a draft next time." and offers *Quit and Keep as Draft*, which sends nothing. Otherwise it says "Fini could not save its Outbox, so a message that has not gone when Fini closes is lost." *Send Now and Quit* then also tries the queued messages at once, and asks again if one is still waiting after it. When the words change, a press within 0.5 s of that does not count (decisions.md D237). When a message was taken back and the disk has not answered since, or refuses every change to the Outbox's file, a quit says "Fini did not quit" and "A message you took back could still be sent, because Fini can't update its Outbox on this Mac's disk. Try quitting again in a moment.", and Fini stays open (decisions.md D236).
  Acceptance: Press `Cmd-Q` 2 s after Send, then Enter: Fini stays open, nothing is sent early, and Undo still works. Press `Cmd-Q` again and choose *Send Now and Quit*: within 10 s Fini quits and the message is in Gmail Sent; on relaunch the Outbox is empty. Repeat choosing *Quit and Send at Next Launch*: nothing is in Gmail Sent while Fini is closed, and on relaunch within 15 minutes the message is sent at once. With the Outbox's folder not writable, only Cancel and *Send Now and Quit* are offered.
- **REQ-CMP-39** Sends during their hold and discarded drafts are entries on the one undo stack shared with triage (03 REQ-TRI-25); Undo reverses the most recent entry whatever its kind, and an entry leaves the stack when its hold expires.
  Acceptance: Send a reply, then press `E` on another thread, then `U`: that thread returns to the inbox and the send is still counting down; press `U` again within the hold: the send is cancelled and the draft reopens.
- **REQ-CMP-40** After a crash, force quit or sleep, a held message whose release time has passed is sent at once if it is at most 15 minutes overdue; otherwise it is not sent, and the user is asked to *Send now*, *Edit* or *Discard*. This is about the hold: a message whose hold was over, waiting or on its way when Fini ended, goes on under REQ-CMP-31. After *Start Again* every message in the Outbox asks (decisions.md D271).
  Acceptance: Send, force-quit Fini within 2 s, and relaunch after 1 minute: the message is sent at launch. Send, sleep the Mac within 2 s for 20 minutes, and wake: the prompt appears and Gmail Sent does not contain the message.
- **REQ-CMP-54** A message whose draft Gmail held is sent only while Gmail still has that draft. Fini looks when the hold is over, just before it sends. If Gmail says the draft is gone, the message is not sent: it stays in the Outbox, also over a relaunch, and the user is asked to *Send anyway*, *Edit* or *Discard*. *Send Now and Quit* (REQ-CMP-38) then keeps Fini open. Anything else that keeps Gmail from answering is a failed try under REQ-CMP-31. A message Fini itself has already sent is found in Sent first and never asked about. `fini-sendd` does not send it and leaves it for the app (decisions.md D193).
  Acceptance: (1) Save a draft in Fini, delete it in Gmail on the web, then press Send: after the hold nothing is in Gmail Sent, and Fini asks. Relaunch: it asks again. (2) *Send anyway*: exactly one copy is in Gmail Sent and no draft is left. (3) Repeat with the network off when the hold ends: Fini does not ask, and sends once the network is back and the draft is still there. (4) A message sent before its first save makes no request about a draft.

### Signatures

- **REQ-CMP-41** The signature sits after the body and above any quoted text. In the `text/plain` part, and with *Plain text only*, it is the HTML signature converted to text, with no HTML tags. A `-- ` delimiter line precedes it only when nothing follows the signature. A signature placed above quoted or forwarded text has no delimiter line (D3).
  Acceptance: A reply from an alias whose signature is HTML with a link and a bold name, sent with *Plain text only*, has a single `text/plain` part in which the signature appears as readable text after the body and above the `> ` quoted lines. No line of that part is `-- ` or `--`, and the part contains no `<` tags. A new message from the same alias, and a reply whose quote was removed before sending, each end with a `-- ` line followed by the signature text.
- **REQ-CMP-42** The signature block can be removed or converted to editable text for one message without changing the alias's stored signature; an alias with no signature adds nothing.
  Acceptance: Removing the block and sending gives a message with no signature, and the next new draft from that alias has it again. A draft from an alias whose signature is empty in Settings contains no `-- ` line and no `gmail_signature` element.

### Quoting

- **REQ-CMP-43** A reply or forward carries every `cid:` part that its quoted HTML references, as inline `multipart/related` parts with the original `Content-ID`s.
  Acceptance: Replying to a message with an inline logo delivers a message in which the logo renders inline inside the quote in Gmail web and Apple Mail, and the quoted HTML is byte-identical to the original's.
- **REQ-CMP-44** A plain-text-only original is quoted as escaped text in a `gmail_quote` blockquote in the HTML part, and every quoted line is prefixed `> ` in the `text/plain` part.
  Acceptance: Replying to a `text/plain` message containing `<b>hi</b>` shows the literal text `<b>hi</b>` in the quote, and the reply's plain part contains the line `> <b>hi</b>`.
- **REQ-CMP-45** The composer and the HTML preview render quoted content under the reader's remote-content blocking.
  Acceptance: Replying to a message with a remote image from an unallowed sender makes no request to the image host while composing and previewing (verified with a proxy log).

### Draft lifecycle

- **REQ-CMP-46** Discard closes the composer and deletes the provider draft; Undo recreates it with the same content and reopens it.
  Acceptance: `Cmd-Shift-Delete` on a reply draft removes it from Gmail web Drafts within one sync; `U` in the reader brings it back in Gmail Drafts and reopens the inline composer with the text intact.
- **REQ-CMP-47** Opening an existing draft resumes it in its surface: a draft that replies into a synced thread opens inline in that thread if the list shows it, any other draft opens in a compose window, and a draft already open is focused rather than opened twice. The draft is fetched from Gmail each time, also after a relaunch, and opens only once all of it is here: To, Cc, Bcc, Subject, text, attachments byte for byte, and the quoted mail, which is saved back exactly as it was. A draft that cannot be fetched is not opened, and Fini says why: it is no longer in Gmail, or Gmail could not be reached, or "Fini couldn't open this draft. It is still in Gmail.", with a button *Open in Gmail* that opens its conversation there; in an account that is not Gmail's, only the first sentence and no button (decisions.md D224, D234). Opening alone writes nothing to Gmail. A draft without an HTML part stays plain text.
  Acceptance: A reply draft created in Gmail web opens inline at the foot of its thread when chosen with `Enter` in Drafts; a new-message draft from Gmail web opens in a compose window; choosing either again focuses the open composer. Opened and closed without an edit, the draft in Gmail is byte for byte the same.
- **REQ-CMP-55** A draft with formatting that Markdown cannot keep (REQ-CMP-17), such as coloured text, says so at the first edit, in one line in the composer: *Edit anyway* or *Cancel*. Until the answer nothing is saved to Gmail, and neither the window nor Fini closes. *Cancel* puts back the draft as it was opened. Sending such a draft asks too, once. When it is not certain that nothing is lost, Fini asks, so it can ask about a draft with no formatting at all (decisions.md D194). *Edit anyway* keeps the pictures of the draft and adds none: when its text would show another one as Markdown, all of it is sent as written, as with REQ-CMP-50. While the question is open, the header does not say that the draft is saved.
  Acceptance: A draft with red text from Gmail web, edited in Fini, shows the line; *Cancel* leaves it in Gmail byte for byte; *Edit anyway* saves, and it does not ask again.
- **REQ-CMP-56** However Fini ends (`Cmd-Q`, the menu, the Dock, an update, log out, shut down), it first writes every unsaved draft to a file on this Mac, then saves them to Gmail, and waits at most 5 s in all. What Gmail did not take stays in the file, whole: recipients, reply thread, quoted mail, attachments. The saved drafts that are open are in the file too, with the message id Gmail confirmed. At the next start each opens in a compose window, a reply too, still linked to its draft in Gmail; a text Gmail did not have is saved once Gmail answers. A draft that was changed or is gone in Gmail in the meantime is not written over: a text Gmail never got stays open with one line that says why, and becomes a new draft only when the person edits, saves or closes it (going to another conversation, or Done, is none of these: a reply closes unsaved, keeps its marker and says it again when it is back); the window of a text Gmail had closes, unless something was typed in it. A draft whose question is still open is kept, not saved. Quitting sends nothing, and nothing from the file is sent or put in the Outbox by itself. If a draft can be neither saved nor kept, `Cmd-Q`, the menu, the Dock's Quit and an update say so and Fini stays open (decisions.md D195). Removing an account takes its drafts out of the file (REQ-SEC-29). A draft from the file whose From is none of its account's addresses stays in that account only if Gmail has it there; else it waits for a From address, as one whose account is no longer in Settings does. An entry of the file that Fini can't read leaves the others: they open as usual, the file is set aside, and Fini says "Fini could not read every draft it kept on this Mac. The file was set aside, not deleted. The drafts it could read are open." (decisions.md D224, D234). The line has *Show in Finder* and *Delete*, and *Delete* asks first (decisions.md D275). While Fini runs, a text whose save failed is in the file too, until Gmail has it (decisions.md D226). A message that is in the Outbox at a start opens no draft from the file, unless the draft has more than words and the message can't be read back (decisions.md D227, D228). While the Outbox can't be saved, the file also has each message that the Outbox's file does not have, until Gmail accepts it or the person discards it; at the next start it opens as a draft (decisions.md D233).
  Acceptance: Without a network, type in a reply, quit at once, start, quit and start again: the reply is there with its recipients and quote, and once online Gmail has it as one draft. Change that draft on a phone before the last start: Gmail keeps the phone's version, and the line says so. Quit online with a draft open, start and type one letter: Gmail still has one draft, with its recipients and files.

### Replying to your own message

- **REQ-CMP-48** When the original's `From` is a connected address, Reply addresses the original's `To` (Reply all adds its `Cc`), and From is that same address.
  Acceptance: Selecting a message in Sent that Patrick sent from `billing@` to a client and pressing `R` gives a draft addressed to the client, not to Patrick, with From `billing@`.

### Providers

- **REQ-CMP-49** Drafts and sends use each provider's mechanism in D9's table, and a provider marked `ClientAppends` gets a copy of every sent message in its Sent mailbox.
  Acceptance: A message sent from an IMAP account appears in that account's Sent folder (seen from another IMAP client) exactly once, and its draft is gone from Drafts.

### `mailto:`

- **REQ-CMP-50** A `mailto:` URL (RFC 6068) opens a compose window with To, Cc, Bcc, Subject and Body prefilled and From set to the *Default account for new mail*; other header fields are ignored, the body is sent as written rather than as Markdown, and nothing is sent automatically. A `mailto:` link clicked in a message opens the same window.
  Acceptance: `open "mailto:a@x.com?subject=Hi&body=Test"` opens a compose window with To `a@x.com`, Subject "Hi" and body "Test", and after 60 s with no input nothing has been sent and no Outbox entry exists; `mailto:a@x.com?from=evil@x.com` leaves From at the default account.

### Spelling

- **REQ-CMP-51** The compose body and subject are spell-checked as the user types (L5): misspelt words are underlined and the context menu offers corrections, skipping quotes, signatures, code, URLs and addresses.
  Acceptance: Typing "recieve" in the body underlines it within 1 s, and the context menu offers "receive", which replaces it when chosen; a URL containing "recieve" is not underlined.

### Agent drafts by keyboard

- **REQ-CMP-52** The Agent Drafts queue is operable with the keyboard alone (09 `AgentDrafts`), and Approve is never bound to `Cmd-Enter`.
  Acceptance: From the inbox, `G A`, `J`, `Enter` opens the second agent draft in a composer as a provider draft, with no mouse use; pressing `Cmd-Enter` in the queue beforehand left every draft in the queue.
- **REQ-CMP-53** Reject takes an optional one-line reason and removes the draft. Each agent draft yields exactly one `draft_reviewed` event, at its terminal event (D8, decisions.md D57). Send emits `approved` if the body is unchanged since the agent wrote it, otherwise `edited`. Discard emits `discarded`. Reject emits `rejected` with the reason. Approve emits nothing.
  Acceptance: Read with `events_since` by the authoring client. (1) `Shift-Delete`, typing "too formal" and `Enter` yields one `rejected` event with that reason, and nothing is written to the provider. (2) `Enter` on a second draft yields no event; sending it unchanged yields one `approved` event once the undo-send hold ends. (3) On a third draft, `I`, changing one word, `Esc`, `Enter`, then sending yields one `edited` event. (4) A fourth draft approved, changed in compose and sent yields one `edited` event. (5) A fifth draft approved, then discarded with `Cmd-Shift-Delete` and undone with `U`, yields no event. (6) Each draft yields no second event.

## References

- Gmail API, `users.settings.sendAs` (aliases and signatures): https://developers.google.com/gmail/api/reference/rest/v1/users.settings.sendAs
- Gmail API, creating and sending drafts: https://developers.google.com/gmail/api/guides/drafts
- Gmail API, `users.drafts` resource: https://developers.google.com/gmail/api/reference/rest/v1/users.drafts
- Gmail API, sending email: https://developers.google.com/gmail/api/guides/sending
- Gmail API, uploads (simple, multipart, resumable): https://developers.google.com/gmail/api/guides/uploads
- Microsoft Q&A, signatures not available through Graph: https://learn.microsoft.com/en-us/answers/questions/1093518/user-email-signature-management-via-graph-api
- Microsoft 365 Developer Platform idea, Graph support for roaming signatures: https://techcommunity.microsoft.com/idea/microsoft365developerplatform/graph-api-support-for-roaming-signatures/4106799
- Microsoft Graph, `message: createReply`: https://learn.microsoft.com/en-us/graph/api/message-createreply
- PnP sample, delaying message delivery through Graph with `PidTagDeferredSendTime`: https://pnp.github.io/script-samples/graph-delay-message-delivery/README.html
- MS-OXOMSG, `PidTagDeferredSendTime`: https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-oxomsg/718cf9a3-3276-4f77-9f65-2b8dcf536bad
- RFC 8621, JMAP for Mail (Identity, EmailSubmission): https://www.rfc-editor.org/rfc/rfc8621
- RFC 5322, Internet Message Format (§3.6.4 identification fields): https://www.rfc-editor.org/rfc/rfc5322
- RFC 2392, Content-ID and Message-ID URLs: https://www.rfc-editor.org/rfc/rfc2392
- RFC 2387, `multipart/related`: https://www.rfc-editor.org/rfc/rfc2387
- RFC 3676, `text/plain` format and the signature delimiter: https://www.rfc-editor.org/rfc/rfc3676
- Gmail's opt-in placement, "Insert this signature before quoted text in replies and remove the '--' line that precedes it" (default is below the quote): https://www.bettercloud.com/monitor/the-academy/insert-gmail-signature-before-quoted-text/
- Thunderbird strips text after `-- ` from the quote on reply: https://bugzilla.mozilla.org/show_bug.cgi?id=142439, https://bugzilla.mozilla.org/show_bug.cgi?id=201581, https://bugzilla.mozilla.org/show_bug.cgi?id=216678
- RFC 6068, the `mailto` URI scheme: https://www.rfc-editor.org/rfc/rfc6068
- RFC 6154, IMAP special-use mailboxes (`\Drafts`, `\Sent`): https://www.rfc-editor.org/rfc/rfc6154
- Microsoft Graph, `message: send`: https://learn.microsoft.com/en-us/graph/api/message-send
- Apple, `NSSpellChecker`: https://developer.apple.com/documentation/appkit/nsspellchecker
- Microsoft, Spell Checking API (`ISpellChecker`): https://learn.microsoft.com/en-us/windows/win32/intl/spell-checker-api
- CommonMark spec: https://spec.commonmark.org/ — GitHub Flavored Markdown spec: https://github.github.com/gfm/
- `pulldown-cmark`: https://github.com/pulldown-cmark/pulldown-cmark
- Mimestream, using aliases (From selection and preference): https://mimestream.com/help/user-guide/aliases
- Mimestream, keyboard shortcuts (Send and Archive `⇧⌘⏎`): https://mimestream.com/help/user-guide/keyboard-shortcuts
- Superhuman, Speed Up With Shortcuts: https://help.superhuman.com/hc/en-us/articles/45191759067411-Speed-Up-With-Shortcuts
- Apple Mail keyboard shortcuts: https://support.apple.com/guide/mail/keyboard-shortcuts-mlhlb94f262b/mac
