# 06 — Attachments (ATT)

Covers how attachments are stored, previewed, dragged, saved and opened; inline images; large files and cloud links; the attachment library across every account; calendar invites; `winmail.dat`; and the safety rules for files that can run.

## Context

Patrick asked for attachments handled "very well". In his mail, attachments are mostly business documents: invoices and receipts (PDF), contracts and statements of work (PDF, DOCX), spreadsheets, screenshots, and calendar invites. The common jobs are:

- **Look at it now** without leaving the keyboard or opening another app.
- **Find it later**: "the PDF Xero sent in March", "the SOW from that client", across every account, without remembering which inbox it arrived in.
- **Move it somewhere**: drag into Finder, a Slack message, or a new email; save all to a folder.
- **Not get hurt**: an attachment is the most common way malware arrives by mail.

Apple Mail, Gmail and Outlook each do some of this. None has a library of attachments across accounts, and none keeps the keyboard flow while previewing.

## Model

Every attachment, inline part and cloud link is one record in the local store:

| Field | Notes |
|---|---|
| `id` | Fini ID |
| `account`, `message_id`, `thread_id` | Where it came from |
| `part_id` / provider attachment ID | For lazy download (Gmail `users.messages.attachments.get`) |
| `filename` | As declared, after sanitising (below) |
| `declared_type`, `sniffed_type` | MIME type from the message, and from magic bytes once downloaded |
| `size` | Declared size, then actual |
| `sha256` | After download; used for de-duplication |
| `disposition` | attachment, inline, cloud link, extracted (from `winmail.dat` or an archive listing) |
| `content_id` | For `cid:` resolution |
| `sender`, `date`, `subject` | Copied from the message for fast library queries |
| `state` | metadata only, downloading, cached, pinned, failed |
| `risk` | none, caution, dangerous (below) |

Metadata for every attachment is recorded at sync time from the message structure, so the library and search work before anything is downloaded. Bytes are downloaded on demand (preview, open, save, drag), and also in the background for attachments under 10 MB on messages from the last 30 days, so most previews are instant. The cache has a size cap (default 5 GB) with least-recently-used eviction; pinned files are never evicted.

**The cache holds ciphertext only.** Cached attachment bytes are AES-256-GCM ciphertext under the SEC cache key (REQ-SEC-06). No cached file can be handed to another process as it stands. Every hand-off therefore follows one rule:

| Operation | Where the plaintext goes | When it is removed |
|---|---|---|
| Quick Look | REQ-SEC-07 per-session decrypt directory (`0700`) | When the Quick Look panel closes |
| Open, Open with (including Add to Calendar, which opens the file in Calendar), drag out, Copy | The same `0700` per-session decrypt directory, as `0400` (read-only) files | They live until Fini quits; they are wiped on quit and again at the next launch |
| Save, Save all, drag to a folder via file promise | The destination the user chose | Never (it is the user's file) |

This is the lifetime decisions.md D47 fixes, and REQ-SEC-07 states the same. Every plaintext file in the temporary directory carries the quarantine attribute, exactly like a saved file. No plaintext attachment byte is ever written under the cache directory. A file opened in another app is read-only and deleted on quit, so edits made there are not silently lost: the app reports the file as locked and offers Duplicate; to keep a file, Patrick saves it. MIME structure comes from [mail-parser](https://docs.rs/crate/mail-parser/latest), which exposes attachments as a flat list per RFC 8621.

## In the thread

Each message card has an attachment strip: one chip per attachment with a type icon or thumbnail, the file name, size and a risk marker. The strip is a keyboard focus context of its own (`AttachmentStrip`). Its commands are listed here by name; the keys that run them are owned by `09-keyboard-commands.md` (decisions.md D29), so this file assigns none (keys: see `09-keyboard-commands.md`). REQ-ATT-27 to REQ-ATT-31 specify each command.

| Command | Command ID | What it does |
|---|---|---|
| Focus attachment strip | `fini.attachment.focus_strip` | Move focus from the message body into the strip, onto the first chip |
| Next attachment / Previous attachment | `fini.attachment.next`, `fini.attachment.previous` | Move to the next or previous chip |
| Quick Look attachment | `fini.attachment.quick_look` | Quick Look the focused chip (toggle) |
| Quick Look attachments | `fini.attachment.quick_look_all` | Quick Look the message's attachments (File menu's Quick Look Attachments) |
| Open attachment | `fini.attachment.open` | Open the focused chip with the default app |
| Save attachment | `fini.attachment.save` | Save the focused chip to the last-used folder, with no panel |
| Save attachment as… | (menu only) | Save panel for one attachment, from the File menu and the chip's context menu |
| Save all attachments | `fini.attachment.save_all` | Save every attachment of the message (File menu's Save Attachments…) |
| Copy attachment | `fini.attachment.copy` | Copy the file to the pasteboard |
| Reveal attachment in Finder | `fini.attachment.reveal` | Reveal the last saved copy in Finder |
| Leave attachment strip | `fini.attachment.leave` | Return focus to the message body |

**Inline images** (`Content-Disposition: inline` with a `Content-ID` referenced by the HTML) are drawn in the body, not in the strip. Inline parts that the HTML does not reference (common in Apple Mail and iOS messages) are shown in the strip, so nothing is hidden. Signature logos smaller than 10 KB that are referenced inline are never shown in the strip or the library.

## Quick Look

Quick Look attachment (`fini.attachment.quick_look`; keys: see `09-keyboard-commands.md`) on a focused chip opens the system Quick Look panel ([QLPreviewPanel](https://developer.apple.com/documentation/quicklookui/qlpreviewpanel.md)), the same panel Finder uses. The panel is a single shared instance per app, driven through a data source and delegate; items conform to [QLPreviewItem](https://developer.apple.com/documentation/quicklookui/qlpreviewitem.md). Fini bridges it with `objc2`: the data source is the list of attachments in the current message (or the current library selection), so the panel's own next and previous navigation steps through them, and closing the panel (the same command again, or the panel's own close) returns focus to the chip. The File menu's Quick Look Attachments runs Quick Look attachments (`fini.attachment.quick_look_all`), as the long-standing Quick Look menu item does in other Mac apps ([QuickLookDownloader sample](https://developer.apple.com/library/archive/samplecode/QuickLookDownloader/Listings/README_md.html)).

Quick Look needs a plaintext file on disk, so preview downloads the bytes if needed (progress in the chip), decrypts them into the per-session temporary directory, and hands the panel that path; the file is deleted when the panel closes. Quick Look generators run out of process in Apple's sandbox, which is why previewing is treated as safer than opening.

**HTML and SVG attachments do not go to Quick Look.** Quick Look's HTML and SVG previews are WebKit-based and Fini cannot prove they make no network request, which would bypass REQ-RDR-10. `.html`, `.htm`, `.xhtml`, `.svg` and `.svgz` attachments (by extension or sniffed type) are previewed instead in a Fini sheet that uses the RDR pipeline: the ammonia sanitiser, the chosen renderer, and remote content blocked with no "load" option. Their library thumbnails are a type icon, never a Quick Look thumbnail.

**GPUI integration.** `QLPreviewPanel` finds its controller by walking the responder chain for an object that implements `acceptsPreviewPanelControl:`, `beginPreviewPanelControl:` and `endPreviewPanelControl:`. GPUI owns the `NSWindow`, `NSView` and app-delegate classes, so Fini adds these three methods to GPUI's `NSWindow` subclass at launch with the objc2 runtime (`class_addMethod`), forwarding to a Rust controller that sets the data source and delegate. The delegate's `previewPanel:handleEvent:` forwards the panel's own next, previous and close events to step items and to close the panel and refocus the chip; the keys that open the panel are 09's (D29). If runtime method addition proves fragile across GPUI versions, Fini carries a small patch in its GPUI fork instead. This is proved by a week-one spike (REQ-ATT-32) before the feature is built.

On Windows the equivalent is hosting an `IPreviewHandler` (the shell preview handler interface) in a child window. This is later work, after the macOS MVP. Where no handler exists for a type, Fini falls back to its own preview for images, PDF (via the platform PDF renderer) and text, and "Open" for the rest.

## Drag out and drag in

**Out.** Dragging a chip (or several selected chips, or a library selection) onto Finder, the desktop, or another app delivers the files. Fini uses [NSFilePromiseProvider](https://developer.apple.com/tutorials/data/documentation/appkit/supporting-drag-and-drop-through-file-promises.md) so a not-yet-downloaded attachment downloads, and is decrypted, straight to the drop destination at drop time rather than blocking the drag start. For targets that read only file URLs and ignore promises (a known gap reported on the [Apple developer forums](https://developer.apple.com/forums/thread/737417)), Fini also offers a file URL when the bytes are already cached: it decrypts them into the per-session temporary directory at drag start and offers that path, never a path in the cache.

**GPUI integration.** GPUI exposes no outbound external drag. Fini detects the drag gesture in the GPUI chip element (mouse down then movement beyond the system drag threshold), takes GPUI's content `NSView` from the window through objc2, and calls `beginDraggingSessionWithItems:event:source:` on it with the current `NSEvent` (`NSApp.currentEvent`, the mouse-dragged event being handled) and a Rust-backed `NSDraggingSource`. The items are one `NSDraggingItem` per file, each with an `NSFilePromiseProvider` (plus the decrypted file URL when cached). This is proved by the same week-one spike (REQ-ATT-32). The Windows equivalent, `DoDragDrop` with an `IDataObject` offering `CFSTR_FILEDESCRIPTOR`/`CFSTR_FILECONTENTS`, is later work.

**In.** Dropping files onto a compose window attaches them. Dropping files onto the message list or the reader opens a new compose window with them attached. Dropping onto a reply-inline area attaches to that reply. Dropped folders are refused with a message offering to zip them.

## Save, Save all, Open with

- **Save attachment** (`fini.attachment.save` on a chip) writes the file to the last-used save folder (initially the Downloads folder set in Settings) without a panel, with the same ` (2)` collision rule as Save all, and shows a toast naming the path. **Save attachment as…** (File menu and the chip's context menu; it has no key, see `09-keyboard-commands.md`) opens a save panel defaulting to that folder.
- **Save all attachments** (`fini.attachment.save_all`, also the File menu's Save Attachments…) writes every attachment of the message to a chosen folder (default: Downloads), without a panel per file. Name collisions get ` (2)`, ` (3)` suffixes, never overwrite.
- **Open attachment** (`fini.attachment.open`) opens with the default app.
- **Open with** lists the apps that can open the file, from [NSWorkspace `URLsForApplications(toOpen:)`](https://developer.apple.com/documentation/appkit/nsworkspace.md), opened with `open(_:withApplicationAt:configuration:completionHandler:)`. Fini remembers the last choice per file type.
- **Copy attachment** (`fini.attachment.copy` on a chip) decrypts the file into the per-session temporary directory and puts its file URL on the pasteboard, so pasting in Finder copies the file and pasting into another app attaches it.
- **Reveal attachment in Finder** (`fini.attachment.reveal`) shows the most recent copy Fini saved for this attachment (from Save, Save all or Save As) in Finder. It is enabled only while that saved file still exists at the recorded path. The cache is never revealed, because it holds ciphertext.

Keys for all of these: see `09-keyboard-commands.md`. Every file Fini writes outside its own cache carries the quarantine flag (below).

## Large files and cloud links

Gmail caps the attachments of one message at 25 MB in total, and replaces larger files with a Google Drive link ([Gmail Help](https://support.google.com/mail/answer/6584?hl=en)). Microsoft Graph represents OneDrive and SharePoint links as a `referenceAttachment` ([Microsoft Learn](https://learn.microsoft.com/en-us/graph/api/resources/referenceattachment?view=graph-rest-1.0)).

On receipt, Fini detects cloud links in provider metadata (Graph `referenceAttachment`) and in the message body, and shows each one as a chip in the attachment strip with a cloud marker, the file name where the provider gives one, and "Open in browser".

Body links are matched against **file-share URL patterns**, not domains, so a footer or marketing link to a service's home page never becomes a chip. The patterns ship as a data file (`cloud-links.toml`) with unit tests, and are matched against the link's real `href`. Redirects are never followed, so a click-tracking URL that does not itself match a pattern is not a chip:

| Service | File-share patterns (host, path) |
|---|---|
| Google Drive | `drive.google.com/file/d/<id>`, `drive.google.com/open?id=<id>`, `drive.google.com/drive/folders/<id>` |
| Google Docs | `docs.google.com/{document,spreadsheets,presentation,forms}/d/<id>` |
| OneDrive | `1drv.ms/<type>/<id>`, `onedrive.live.com/?…(resid\|cid)=…`, `onedrive.live.com/redir?…` |
| SharePoint | `<tenant>.sharepoint.com/:<type>:/…`, `<tenant>-my.sharepoint.com/personal/…` |
| Dropbox | `dropbox.com/s/<id>/…`, `dropbox.com/scl/fi/<id>/…`, `dropbox.com/scl/fo/<id>/…`, `dropbox.com/sh/<id>/…` |
| Box | `app.box.com/s/<id>`, `<sub>.app.box.com/s/<id>`, `app.box.com/file/<id>` |
| WeTransfer | `we.tl/t-<id>`, `wetransfer.com/downloads/<id>/…` |

A link to `https://www.dropbox.com/`, `https://drive.google.com/` or any other path not in the table produces no chip. Cloud chips are included in the library with disposition "cloud link". Fini does not download cloud files, because doing so needs Drive or OneDrive scopes Fini does not request.

On send, compose (see `05-compose.md`) warns before the provider limit is reached and offers to remove the attachment or to insert a link the user has copied. Uploading to Drive from Fini is a later feature, because it needs an extra OAuth scope.

**Download progress and resume, per provider.** Every attachment download over 5 MB shows progress in the chip and can be cancelled. Resuming after a network drop depends on the provider:

| Provider | Ranged download | Behaviour after a drop |
|---|---|---|
| Gmail (Tier 1, MVP) | **None.** `users.messages.attachments.get` returns the whole attachment as base64url in a JSON body; there is no range parameter. Gmail also refuses incoming messages over 50 MB, so a single attachment is at most about 35 MB once MIME-encoded. | The download restarts from zero, automatically, up to 3 times with backoff; the chip shows "Restarted". |
| IMAP (later tier) | Yes: partial `FETCH BODY[<part>]<<offset>.<length>>` (RFC 3501 §6.4.5) | Resumes at the last decoded offset. |
| Microsoft Graph (later tier) | Not documented for `/attachments/{id}/$value`; Microsoft documents `Range` only for OneDrive/SharePoint `driveItem` content. | Fini probes: the first request sends `Range: bytes=0-`. A `206 Partial Content` reply marks the account as range-capable and later drops resume with `Range`; a `200` reply means restart from zero, as on Gmail. |
| JMAP (later tier) | RFC 8620 download URLs are plain HTTP GETs; range support is server-specific. | The same `206` probe as Graph. |

The `Provider` trait exposes this as a capability (see Cross-file dependencies), so the UI never promises a resume the provider cannot honour.

## Attachment library

A view, opened by the command Go to attachment library (`fini.go_to.attachments`; keys: see `09-keyboard-commands.md`, which carries decisions.md D66), lists every attachment across every account in one place.

- **Layouts.** A list (name, type, size, sender, account, date, subject) and a thumbnail grid. The command Switch attachment layout (`fini.attachment.toggle_layout`) switches between them. The library is its own keyboard focus context (`AttachmentLibrary`); keys: see `09-keyboard-commands.md`.
- **Filters.** Type group (images, PDFs, documents, spreadsheets, presentations, archives, calendar, audio/video, other), account, sender or sender domain, date range, size range, cached only, risk level.
- **Search.** Free text matches file name, sender, subject and, from the Later local-index milestone, text extracted from PDFs and documents (see [Text extraction](#text-extraction) below; this file owns extraction, `07-search.md` indexes its output). The operators `filename:`, `has:attachment` and `larger:` work here as they do in mail search.
- **De-duplication.** Files with the same SHA-256 appear once, marked "in 4 messages". Show duplicate messages (`fini.attachment.show_duplicates`) on the row opens the list of those messages; Open on one opens it. This collapses a contract that went back and forth five times.
- **Actions.** Every action from the thread (preview, open, open with, save, drag, copy) works on a library selection, including multiple selection. Show source message (`fini.attachment.show_source`) jumps to the source message (the newest one, for a de-duplicated row) in the reader.
- **Speed.** The library is queried from the local store, so it works offline for every attachment whose metadata has synced.

## Text extraction

Text from PDF and Office attachments feeds library search, local search (`07-search.md`) and the agent text tool (REQ-ATT-26). **This file owns extraction.** It ships in the **Later local-index milestone** (VISION: "local FTS" is Later), not in the MVP; until then the library searches file names, senders and subjects only, and no agent can fetch attachment text.

- **Process isolation.** Extraction never runs in the Fini process. A separate helper binary, `fini-extract`, is launched per job and signed with its own entitlements: `com.apple.security.app-sandbox` with no network, no file access entitlements and no inherited sandbox exceptions. Fini decrypts the attachment in memory and passes the bytes on the helper's stdin; the helper writes UTF-8 text to stdout. It has no path to read and nowhere to write.
- **Limits.** Input at most 50 MB; output truncated at 2 MB of text; 10 s wall-clock, after which Fini kills it; resident memory watched by Fini and the helper killed above 512 MB. One helper at a time, at background priority. A killed or failed job records "text not extracted" with the reason, and is not retried until the next app version.
- **Engines.** PDF: Apple PDFKit (`PDFDocument(data:)` then `.string`) on macOS, inside the helper. DOCX, XLSX and PPTX: a pure-Rust reader (the `zip` crate plus `quick-xml`) that reads only the text parts (`word/document.xml`, shared strings and sheets, slide XML), with a zip-bomb guard of at most 1,000 entries and a 100:1 expansion ratio. Plain text, CSV and Markdown are read directly. Other types are not extracted.
- **Fuzzing.** The OOXML reader has a `cargo fuzz` target run in CI, like the TNEF decoder. PDFKit is Apple's code and cannot be fuzzed by Fini, which is why it runs only inside the sandboxed, resource-limited helper.
- **Storage.** Extracted text is stored in the encrypted SQLCipher store with the attachment record, and indexed by the local search index.
- **Windows.** The helper uses the same OOXML reader; a PDF text engine for Windows is chosen with the Windows build, and until then Windows extracts no PDF text.

## Calendar invites (`.ics`)

**Milestone: the calendar stages (D178, D179).** Until they ship, a `text/calendar` part or `.ics` file is an ordinary attachment chip, labelled "Calendar invite" with a calendar icon (or its own file name when it has one; an unnamed part hands off as `invite.ics`, REQ-ATT-39): Quick Look previews it and Open hands it to the default calendar app. An invite does not earn the message a paperclip in the list; it gets a calendar icon instead.

`text/calendar` parts and `.ics` attachments are parsed (RFC 5545 with iTIP methods from RFC 5546). The Rust options are [icalendar](https://github.com/hoodie/icalendar) for general parsing and [mailrs-ical](https://docs.rs/crate/mailrs-ical/2.0.0), which models iTIP methods such as `REQUEST`, `REPLY` and `CANCEL` directly.

**The invite card** sits above the body of any message with an invite (frame reader-invite-card-states, L+D): a date badge, title, time in the local zone (with the original zone when it differs), location or meeting link, organiser, guest count, and a status chip. Its states:

| State | Chip | Actions | Note line |
|---|---|---|---|
| New (`METHOD:REQUEST`, no answer yet) | New invite | Yes, Maybe, No; Join when there is a meeting link | Your answer updates the event in Google Calendar, and Google tells the organiser |
| Updated (same `UID`, higher `SEQUENCE`) | Time changed (or what changed) | Yes, Maybe, No, with the earlier answer outlined; the old time shown beside the new | You said Yes before the time changed |
| Cancelled (`METHOD:CANCEL`) | Cancelled | Open in Google Calendar | The organiser cancelled it; Google Calendar has removed it |
| First answer on this account | New invite | Yes, Maybe, No | First answer on this account: Fini explains, then Google asks once for calendar permission |
| Not in your calendar | Not in your calendar | Add to Google Calendar, with an account picker | It went to an address Google Calendar does not see; add it first, then answer. Fini never replies by email on its own |
| Answered | Going, Maybe or Not going | Change answer; Join | You answered Yes on (date); Google told the organiser |

**How an answer is sent (D179).** Fini looks the event up in the account's primary calendar by the invite's `UID` (`events.list` with `iCalUID`) and sets the user's own attendee `responseStatus` with `events.patch` and `sendUpdates=all`. Google then tells the organiser, exactly as when answering in Google Calendar, so Fini, Google Calendar and the organiser agree. This covers Outlook and Teams invites that Gmail has added to the calendar. When the lookup finds nothing, the card is in the Not in your calendar state: Add to Google Calendar imports the invite into the chosen account's calendar (`events.import`) and the card then answers as usual and states whether the organiser was told. Fini never sends an iTIP `REPLY` email on its own.

**Email my answer (D182).** `events.import` has no option to notify anyone, so the organiser of an event added with Add to Google Calendar may never hear the answer. After an answer on such an event the card's note says the answer is saved in Google Calendar and offers **Email my answer**. A click puts one iTIP `REPLY` to the organiser into the normal undo-send hold with the usual Undo toast; nothing is sent without the click, and it is never an MCP tool. The note names the organiser's address before the click, and the button is offered only when the invite's `ORGANIZER` is exactly one plain address. An answer that goes out after a relaunch is recorded too, so it is not offered twice.

**Your own events.** On an event the account itself organises there is no guest's answer to set: the card offers Open in Google Calendar and Fini never patches the event.

**Who can answer.** Only a human click: the card, the Calendar view (`10-window-layout.md`) or a Mac notification's action (`12-settings.md`, Calendar pane). No MCP tool reads calendars or answers invites (D179), in keeping with the rule that agents never send.

**Permission.** The first answer on an account (or turning its calendar on) opens Fini's explanation sheet (frame calendar-google-consent), then Google's consent for `calendar.events` and `calendar.calendarlist.readonly` (REQ-PRV-31, D182). The pending answer is sent as soon as the grant returns; if the user declines, nothing is sent and the card offers Open in Google Calendar.

## `winmail.dat` (TNEF)

Outlook can send attachments wrapped in a TNEF file named `winmail.dat` ([Wikipedia](https://en.wikipedia.org/wiki/Transport_Neutral_Encapsulation_Format)). Fini decodes it and shows the files inside as ordinary chips marked "from winmail.dat", plus the RTF body converted to text when the message has no other body. Two Rust options exist: [`tnef`](https://docs.rs/crate/tnef/latest), a pure-Rust low-level attribute reader, and [`ytnef`](https://docs.rs/crate/ytnef/latest/source/src/lib.rs), bindings to the C libytnef. Fini uses the pure-Rust crate, adding the attachment-extraction layer itself, so no C parser handles untrusted input; the decoder runs with size limits and is fuzzed. The original `winmail.dat` stays available under "Show original".

## Safety

**Quarantine flag.** Every file Fini writes outside its private cache (save, save all, drag out, open, open with) carries the `com.apple.quarantine` extended attribute, so Gatekeeper checks executables on first launch ([Eclectic Light explainer](https://eclecticlight.co/2021/12/11/explainer-quarantine/)). Fini sets `LSFileQuarantineEnabled` in its Info.plist so the system applies it, and also writes it explicitly through the Launch Services quarantine API with Fini as the agent and the sender's address in the origin. The flag is never removed by Fini. On Windows, the equivalent is the Mark of the Web (`Zone.Identifier` alternate data stream), written for the same set of operations.

Command-line tools and archive extractors often fail to set this flag ([Eclectic Light](https://eclecticlight.co/2020/10/29/quarantine-and-the-quarantine-flag/)), and malware commonly strips it ([MITRE ATT&CK T1553.001](https://attack.mitre.org/techniques/T1553%2F001/)), so Fini's own risk rules below do not rely on it alone.

**Risk levels.**

| Level | Examples | Behaviour |
|---|---|---|
| Dangerous | Every extension in the shipped list below; any file whose sniffed type is an executable, Mach-O, PE or ELF binary; a double extension ending in a dangerous extension (`invoice.pdf.app`); a file name containing a right-to-left override character | Red chip. `Open` and `Open with` require a confirmation that names the real type. Not opened by Quick Look in the library grid thumbnails. Never auto-downloaded in the background. |
| Caution | Office files with macros (`.docm`, `.xlsm`, `.pptm`, `.dotm`, `.xltm`, `.potm`, `.ppam`, `.xlam`); archives (`.zip`, `.7z`, `.rar`, `.tar`, `.gz`, `.tgz`) whose listing contains a dangerous file; **password-protected archives, and archives whose listing cannot be read** (for example 7z with encrypted headers, or a corrupt central directory), with the reason "encrypted archive: contents cannot be checked"; HTML and SVG attachments; files whose sniffed type differs from their declared type or extension | Amber chip with the reason. Open works with no extra prompt; the reason is in the chip tooltip and the library. |
| None | Everything else | No marker. |

**The dangerous list is a shipped data file** (`risk-types.toml`), versioned with the app, unit-tested, and covering macOS and Windows because a Windows build is planned. Its initial content:

- macOS: `.app`, `.pkg`, `.mpkg`, `.dmg`, `.img`, `.iso`, `.command`, `.tool`, `.terminal`, `.sh`, `.zsh`, `.csh`, `.scpt`, `.scptd`, `.applescript`, `.workflow`, `.action`, `.prefPane`, `.kext`, `.dylib`, `.jar`, `.inetloc`, `.fileloc`, and `.webloc` pointing to a `file:` URL.
- Windows: `.exe`, `.com`, `.scr`, `.pif`, `.msi`, `.msp`, `.bat`, `.cmd`, `.ps1`, `.psm1`, `.vbs`, `.vbe`, `.js`, `.jse`, `.wsf`, `.wsh`, `.hta`, `.cpl`, `.msc`, `.lnk`, `.url`, `.reg`, `.inf`, `.dll`, `.appx`, `.msix`, `.vhd`, `.vhdx`.

**Raising risk for suspicious messages.** The risk is raised one level, never lowered, when the message fails DMARC (the trusted provider verdict, REQ-RDR-21) or is waiting in the Screener as a first-time sender (`03-inbox-triage.md`): none becomes caution, caution becomes dangerous. The chip's reason names the cause ("raised: sender failed DMARC" or "raised: first-time sender in Screener"). A dangerous file stays dangerous. The level drops back to its base when the sender is accepted from the Screener; a DMARC failure is permanent for that message.

**File names.** Declared names are sanitised before any file is written: path separators and `..` removed, control and bidirectional-override characters removed, leading dots removed, length limited to 255 bytes, and Windows-reserved names (`CON`, `NUL`) renamed. The original name is kept in metadata and shown on hover.

**Agents.** Over MCP, agents can list attachment metadata in the MVP. From the Later local-index milestone, with `read:body` scope, they can fetch text extracted from documents ([Text extraction](#text-extraction)), fenced as untrusted, as all message content is. Agents can never open, save, execute or forward attachments.

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| Preview | System Quick Look panel | Fini's own previewer for every type: years of work to match Quick Look's format coverage. Open in Preview.app: leaves the keyboard flow. |
| Download policy | Metadata at sync; bytes on demand plus background for small recent files | Download everything: gigabytes of cache for files never opened. Download nothing ahead: Quick Look waits on the network for every preview. |
| Drag out | File promises plus file URL when cached | File URL only: drag start blocks on download. Promises only: some targets ignore promises. |
| Library storage | Same local store as mail, de-duplicated by SHA-256 | Separate database: duplicate sync logic. No de-duplication: a contract that bounced five times clutters the library. |
| TNEF | Pure-Rust `tnef` crate plus Fini's extraction layer | `ytnef` C bindings: a C parser on untrusted input. Ignoring `winmail.dat`: Outlook users' files become unreachable. |
| RSVP | Human-only; sets the user's answer on the event through the Google Calendar API (D179), so Google tells the organiser | Agent RSVP over MCP: an answer reaches the organiser, and agents never send. An iTIP `REPLY` by mail: the attendee's own Google Calendar keeps the old answer. |
| Cloud files | Link chips from file-share URL patterns; no download | Downloading Drive and OneDrive files: needs extra scopes and conflicts with Fini's minimal-scope stance. Matching on domain alone: turns newsletter footers into chips. |
| Cache hand-off | Decrypt to the `0700` per-session directory (or the user's destination); never hand out a cache path | Plaintext cache: defeats SEC D2. Handing out cache paths: gives other apps ciphertext. |
| HTML/SVG preview | Fini's sanitised renderer, remote blocked | Quick Look: may fetch remote resources, bypassing REQ-RDR-10. |
| Text extraction (D64) | Owned here; sandboxed `fini-extract` helper; PDFKit plus pure-Rust OOXML; Later milestone | In-process extraction: a PDF parser bug becomes a Fini compromise. A Rust PDF crate on untrusted input with no isolation: same risk, less mature than PDFKit. |
| Calendar invites (D178, D179) | Invite card in the calendar stages, answered through Google Calendar; an ordinary `.ics` chip until then. Supersedes D65 | Mail RSVP: disagrees with the attendee's own Google Calendar. "Respond in Google Calendar" only: sends the user to a browser for every invite. |
| Library command (D66) | Go to attachment library (`fini.go_to.attachments`); its key is set in 09 per D29 and D66 | A key assigned here: 09 owns every binding (D29). |
| Gmail resume | Restart from zero with progress and cancel | Promising ranged resume: Gmail's attachment API returns the whole file in one JSON body. |

## Limitations and how they are overcome

- **Quick Look is macOS-only, and GPUI does not host it.** Mitigation: runtime methods on GPUI's window class (or a GPUI patch), proved by the week-one spike. On Windows, preview handlers cover common types later; Fini's own image, PDF and text preview covers the rest.
- **GPUI has no outbound drag.** Mitigation: Fini starts the AppKit dragging session on GPUI's own `NSView`, proved by the same spike.
- **Gmail downloads cannot resume.** A dropped download restarts. Mitigation: progress, cancel, automatic restart, and Gmail's 50 MB inbound limit keeps the worst case to about 35 MB.
- **An answer needs the event to be in a Google Calendar.** An invite sent to an alias that Gmail did not add to a calendar has no event to update. Mitigation: the card says so and offers Add to Google Calendar for a chosen account, then answers; it never falls back to a silent email reply (D179).
- **Answering needs one more Google permission per account.** Mitigation: it is asked only on first use, after Fini's explanation, and declining leaves mail untouched and offers Open in Google Calendar (REQ-PRV-31).
- **Files opened in other apps are temporary.** They are deleted on quit. Mitigation: they are written read-only so the app warns before editing, and Save keeps a permanent copy.
- **Extracted text is Later.** Until the local-index milestone, library search does not look inside documents; the library says so in its search placeholder.
- **Some drop targets ignore file promises.** Background download of recent small files means a file URL is usually available; for the rest, Fini shows "Downloading…" on the chip and the user drags again once it is ready.
- **Gatekeeper checks only executables.** The quarantine flag does nothing for a macro document. Fini's caution level covers those, independent of Gatekeeper.
- **The library depends on the synced window.** Attachments from mail older than the local sync window are not in the library until that mail is synced. The library header states the covered date range and offers "search older on server", which runs a provider-native `has:attachment` search (see `07-search.md`).
- **Provider attachment limits are hard.** Fini cannot send past 25 MB through Gmail. Compose warns early and offers a link instead.

## Cross-file dependencies

This file depends on statements in files being revised elsewhere. They must say exactly the following, or the two files disagree.

**15-security-privacy.md (SEC)**

1. **REQ-SEC-07 (decrypt directory):** "Every attachment hand-off (Quick Look, Open, Open with, Add to Calendar, drag out, Copy) decrypts into the per-session temporary directory at mode `0700`; nothing decrypted is written under the cache directory. Quick Look copies are deleted when the panel closes; all other copies when Fini quits; the whole directory is emptied again at launch. Files opened in external apps are written mode `0400`. Every file in the directory carries the quarantine attribute." Replaces "emptied when the viewer closes and again on launch", which does not cover drag, copy or open.
2. **REQ-SEC-06 and D2 (at rest):** cached attachment bytes are AES-256-GCM ciphertext and are never handed to another process; extracted attachment text is stored inside the SQLCipher store, not as files.
3. **Threat model:** lists the `fini-extract` helper as an isolation boundary (App Sandbox, no network, no file entitlements, stdin/stdout only, 50 MB in / 2 MB out / 10 s / 512 MB), and treats PDFKit on untrusted input as contained by it.
4. **D4 / REQ-SEC-15:** the DMARC verdict that raises attachment risk (REQ-ATT-38) is the trusted provider verdict defined in REQ-RDR-21 and REQ-SEC-13.
5. **REQ-SEC-08 / D3:** HTML and SVG attachments are previewed under the same no-remote-request rule as message bodies (REQ-ATT-36), with no "load remote content" option.

**02-accounts-providers.md (PRV)**

1. The `Provider` trait exposes a ranged-attachment-download capability: Gmail `false` (`users.messages.attachments.get` returns the whole attachment as base64url JSON); IMAP `true` (partial `FETCH BODY[<part>]<<offset>.<length>>`); Graph and JMAP decided per account by a `Range: bytes=0-` probe answered `206`.
2. Gmail's limits as used here: 25 MB of attachments per sent message, 50 MB per received message.
3. REQ-PRV-04 keeps the base Google scopes at `gmail.modify`, `openid` and `email`; REQ-PRV-31 adds the calendar scopes per account on first answer (D179, D182), which the invite card relies on.

**Other files (not under revision now)**

- `09-keyboard-commands.md`: owns every key for the commands named in this file (D29): an `AttachmentStrip` context for `fini.attachment.focus_strip`, `next`, `previous`, `quick_look`, `open`, `save`, `copy`, `reveal` and `leave`; `fini.attachment.quick_look_all` and `fini.attachment.save_all` in the Reader; `fini.go_to.attachments` (D66); an `AttachmentLibrary` context for `fini.attachment.toggle_layout`, `show_duplicates`, `show_source`, `quick_look`, `open`, `save` and `copy`. This file states no keys, so 09's conflict check is the only place they are checked.
- `11-menus.md`: Save Attachments… runs `fini.attachment.save_all` and Quick Look Attachments runs `fini.attachment.quick_look_all`, each showing the key 09 assigns; the attachment context menu's Save As… is the only route to a Save As panel for one attachment.
- `16-roadmap.md`: week-one spike "Quick Look and outbound drag from GPUI" with the REQ-ATT-32 pass bar; calendar invite cards and answers (REQ-ATT-22, REQ-ATT-23) in the calendar stages (D178 to D180) and text extraction (REQ-ATT-37, the text part of REQ-ATT-26) in the Later local-index milestone; Windows `IPreviewHandler` and `DoDragDrop` as later work.
- `08-agents-mcp.md`: the attachment text tool appears only from the Later local-index milestone and needs `read:body`.
- `07-search.md`: indexes the extractor's output (already stated there).

## References

- QLPreviewPanel: https://developer.apple.com/documentation/quicklookui/qlpreviewpanel.md — QLPreviewItem: https://developer.apple.com/documentation/quicklookui/qlpreviewitem.md
- File promises for drag and drop: https://developer.apple.com/tutorials/data/documentation/appkit/supporting-drag-and-drop-through-file-promises.md — forum report on promise-ignoring targets: https://developer.apple.com/forums/thread/737417
- NSWorkspace (Open With): https://developer.apple.com/documentation/appkit/nsworkspace.md
- Quarantine flag: https://eclecticlight.co/2021/12/11/explainer-quarantine/ and https://eclecticlight.co/2020/10/29/quarantine-and-the-quarantine-flag/
- MITRE ATT&CK T1553.001, Gatekeeper bypass: https://attack.mitre.org/techniques/T1553%2F001/
- Gmail attachment limits: https://support.google.com/mail/answer/6584?hl=en
- Microsoft Graph referenceAttachment: https://learn.microsoft.com/en-us/graph/api/resources/referenceattachment?view=graph-rest-1.0
- TNEF: https://en.wikipedia.org/wiki/Transport_Neutral_Encapsulation_Format — tnef crate: https://docs.rs/crate/tnef/latest — ytnef crate: https://docs.rs/crate/ytnef/latest/source/src/lib.rs
- iCalendar crates: https://github.com/hoodie/icalendar and https://docs.rs/crate/mailrs-ical/2.0.0
- mail-parser: https://docs.rs/crate/mail-parser/latest
- Gmail `users.messages.attachments.get`: https://developers.google.com/gmail/api/reference/rest/v1/users.messages.attachments/get — Gmail receive limit (50 MB): https://support.google.com/mail/answer/6584?hl=en
- Graph attachment get (`/$value`): https://learn.microsoft.com/graph/api/attachment-get — Graph driveItem content with `Range`: https://learn.microsoft.com/en-us/graph/api/driveitem-get-content
- RFC 3501 §6.4.5 (partial FETCH): https://www.rfc-editor.org/rfc/rfc3501 — RFC 8620 §6.2 (JMAP download): https://www.rfc-editor.org/rfc/rfc8620
- QLPreviewPanelController (responder-chain methods): https://developer.apple.com/documentation/quicklookui/qlpreviewpanelcontroller — NSView `beginDraggingSession(with:event:source:)`: https://developer.apple.com/documentation/appkit/nsview/begindraggingsession(with:event:source:)
- PDFKit `PDFDocument`: https://developer.apple.com/documentation/pdfkit/pdfdocument — App Sandbox: https://developer.apple.com/documentation/security/app-sandbox

## Requirements

- **REQ-ATT-01** Attachment metadata (file name, type, size, sender, account, date, disposition) is stored for every message whose source Fini has, read from that source with no further call to the provider. The bytes are read from the source when they are needed; no second copy is made at sync. Records made from Gmail's own attachment list by Fini 0.1.30 and earlier stay valid.
  Acceptance: After a fresh sync of a test account, the library lists every attachment of the inbox with correct metadata, the attachment cache directory is empty, and the provider was asked for no attachment and no message structure.
- **REQ-ATT-02** Attachments of a message whose source Fini has open from it without a download (REQ-ATT-01). For new mail that came without its source, attachments under 10 MB on messages from the last 30 days are downloaded in the background, except files of the dangerous risk level.
  Acceptance: With its source stored, a message's attachment opens with no request to the provider. After sync of messages without a stored source, a recent 2 MB PDF is cached, a recent 20 MB file and a 60-day-old 2 MB file are not, and a recent `.dmg` is not.
- **REQ-ATT-03** The attachment cache respects a configurable size cap (default 5 GB) with least-recently-used eviction, and never evicts pinned files.
  Acceptance: With the cap set to 100 MB, downloading 150 MB of files evicts the least recently used unpinned files until the cache is at or under 100 MB, and a pinned file remains.
- **REQ-ATT-04** Quick Look attachment (`fini.attachment.quick_look`; keys: see `09-keyboard-commands.md`) on a focused attachment opens the system Quick Look panel on a decrypted copy in the per-session decrypt directory; the panel steps through the message's attachments; closing the panel deletes the copy and returns focus to the chip.
  Acceptance: In a message with three attachments, running Quick Look attachment previews the first, the panel's next item previews the second, closing the panel leaves the second chip with keyboard focus, and the per-session directory holds no file for those attachments afterwards.
- **REQ-ATT-05** Inline images referenced by `cid:` are drawn in the body and not shown in the attachment strip; inline parts not referenced by the HTML are shown in the strip.
  Acceptance: A message with two referenced and one unreferenced inline image shows two in the body and one chip in the strip.
- **REQ-ATT-06** Dragging one or more attachments to Finder writes the plaintext files at the drop location, downloading and decrypting them at drop time if they are not cached, and never offers a path inside the cache.
  Acceptance: Dragging an uncached 5 MB attachment and a cached one to a Finder window produces both files there with SHA-256 matching the provider's bytes, and the dragging pasteboard contains no file URL under the cache directory.
- **REQ-ATT-07** Dropping files onto a compose window attaches them, and dropping files onto the message list or reader opens a new compose window with them attached.
  Acceptance: Dropping two files on each target produces a compose window with exactly those two attachments.
- **REQ-ATT-08** Save all writes every attachment of a message to one chosen folder without overwriting, adding numbered suffixes on name collisions.
  Acceptance: Saving a message with `a.pdf` twice into a folder that already contains `a.pdf` results in `a.pdf`, `a (2).pdf` and `a (3).pdf`, with the original unchanged.
- **REQ-ATT-09** Open with lists the applications the system reports can open the file, opens it in the chosen one, and remembers the choice per file type.
  Acceptance: For a `.csv` the menu lists the same apps as Finder's Open With; choosing Numbers opens it there, and the next `.csv` lists Numbers first.
- **REQ-ATT-10** Every file Fini writes outside its private cache, including decrypted hand-off copies in the per-session temporary directory, carries the `com.apple.quarantine` attribute naming Fini as the agent.
  Acceptance: `xattr -p com.apple.quarantine` on files produced by save, save all, drag out, open and copy returns a value whose agent field is Fini, for each of the five operations.
- **REQ-ATT-11** On Windows, the same four operations write a `Zone.Identifier` stream marking the file as from the Internet zone.
  Acceptance: On Windows 11, `Get-Content -Stream Zone.Identifier` on a saved attachment shows `ZoneId=3`.
- **REQ-ATT-12** Files of the dangerous risk level are shown with a red marker and require a confirmation naming the real file type before Open or Open with proceeds.
  Acceptance: Opening a test `invoice.pdf.app` shows a confirmation stating it is an application; cancelling leaves nothing launched.
- **REQ-ATT-13** Double extensions, right-to-left override characters in file names, and a sniffed type that differs from the declared type each raise the attachment's risk level and show the reason.
  Acceptance: Three test attachments, one for each condition, show the reason text in the chip tooltip and the library row.
- **REQ-ATT-14** Archives are listed without extraction, and an archive containing a dangerous file is marked caution with the inner file named.
  Acceptance: A `.zip` containing `setup.command` shows an amber marker with "contains setup.command", a `.zip` containing `report.scr` shows "contains report.scr", and neither archive is unpacked on disk.
- **REQ-ATT-15** Attachment file names are sanitised before writing: path separators, `..`, control characters and bidirectional overrides are removed, and the result is at most 255 bytes.
  Acceptance: A declared name of `../../etc/passwd` saves as `etc_passwd` (or equivalent with no separators) inside the chosen folder, verified by a unit test over a list of hostile names.
- **REQ-ATT-16** The attachment library lists attachments from every connected account in one view, in list and grid layouts.
  Acceptance: With three accounts connected, the library shows attachments from all three, each with its account marker, and Switch attachment layout switches between list and grid.
- **REQ-ATT-17** The library filters by type group, account, sender or domain, date range, size range, cached state and risk level, and filters combine.
  Acceptance: Filtering PDFs from one sender domain over the last 90 days returns exactly the matching set from a seeded test store.
- **REQ-ATT-18** Library search matches file name, sender and subject and supports the `filename:`, `has:attachment` and `larger:` operators.
  Acceptance: Searching `filename:sow larger:1M` in a seeded store returns only attachments whose names contain "sow" and that are over 1 MB.
- **REQ-ATT-19** Attachments with identical SHA-256 appear once in the library with a count of the messages that contain them.
  Acceptance: The same PDF attached to four messages appears as one library row marked "in 4 messages", listing all four.
- **REQ-ATT-20** Body links matching the file-share URL patterns in `cloud-links.toml` (Google Drive, Google Docs, OneDrive, SharePoint, Dropbox, Box, WeTransfer), and Graph `referenceAttachment` items, appear as cloud chips in the strip and the library; links to any other path on those services do not.
  Acceptance: A test message containing one file-share link for each of the seven services shows seven cloud chips, each opening its URL in the default browser; a message whose only links are `https://www.dropbox.com/` and `https://drive.google.com/` in a footer shows no chip.
- **REQ-ATT-21** Attachment downloads over 5 MB show progress and can be cancelled on every provider; after a network drop they resume from the last offset on providers with ranged download (IMAP partial `FETCH`; Graph and JMAP only when the `206` probe succeeds) and restart from zero, automatically, on Gmail.
  Acceptance: Gmail: interrupting a 30 MB download shows "Restarted", the download completes with matching SHA-256, and cancel mid-download leaves no partial file. IMAP (Dovecot test server): interrupting a 100 MB download resumes without re-fetching the received bytes (request log shows a partial `FETCH` from the offset) and the SHA-256 matches.
- **REQ-ATT-22** (Milestone: calendar stages, D178 and D179.) A message with a calendar invite shows the invite card above the body as frame reader-invite-card-states draws it: title, organiser, local time (and the original zone when different), location or meeting link, guest count, and one of the states new, updated, cancelled, first answer on this account, not in your calendar, or answered, with that state's chip, actions and note line.
  Acceptance: Fixture invites show: one sent in `Asia/Tokyo` shows the Melbourne local time and the Tokyo time; a `METHOD:CANCEL` shows the Cancelled chip and no answer buttons; a second `REQUEST` with a higher `SEQUENCE` and a new time shows the old time beside the new and the earlier answer outlined; an invite whose `UID` the fake Calendar API does not know shows Add to Google Calendar and no answer buttons; an answered invite shows its answer and Change answer.
- **REQ-ATT-23** (Milestone: calendar stages, D179.) Yes, Maybe and No on an invite set the user's own attendee `responseStatus` on the event found by the invite's `UID` through the Google Calendar API with `sendUpdates=all`; they send no email themselves, act only on a human click, and are not exposed to agents over MCP.
  Acceptance: Against a fake Calendar API, Yes on a fixture invite makes exactly one `events.list` by `iCalUID` and one `events.patch` that changes only the user's attendee, to `accepted` (sent alone with `attendeesOmitted: true`, so no other guest's answer is written), with `sendUpdates=all`, and the outbox and SMTP log stay empty; Maybe and No set `tentative` and `declined`; an invite unknown to the API offers Add to Google Calendar and patches nothing until it is added; an event whose organiser is the account itself is never patched; the MCP tool list contains no calendar or RSVP tool.
- **REQ-ATT-24** A `winmail.dat` attachment is decoded and the files inside are shown as ordinary attachments marked "from winmail.dat", with the original still available.
  Acceptance: The libytnef sample `winmail.dat` shows each embedded file as a chip, each saving with correct bytes, and "Show original" saves the `.dat` file.
- **REQ-ATT-25** The TNEF decoder rejects malformed input without crashing and has a fuzz target run in CI.
  Acceptance: The fuzz target runs for 10 minutes in CI with no crash, and a truncated `winmail.dat` shows "could not decode" with the original still saveable.
- **REQ-ATT-26** Agents over MCP can list attachment metadata from the MVP and, from the Later local-index milestone and with `read:body` scope, fetch text produced by the REQ-ATT-37 extractor; they cannot open, save, execute or forward attachments.
  Acceptance: In the MVP build the MCP tool list contains attachment listing only; in the Later build it contains attachment listing and text fetch only, and the extracted text is returned inside an untrusted-content fence.
- **REQ-ATT-27** In the reader, Focus attachment strip (`fini.attachment.focus_strip`) moves keyboard focus from the message body to the first attachment chip, Next attachment and Previous attachment (`fini.attachment.next`, `fini.attachment.previous`) move between chips, Leave attachment strip (`fini.attachment.leave`) returns to the body, and Open attachment (`fini.attachment.open`) opens the focused attachment with the default app. Keys: see `09-keyboard-commands.md`.
  Acceptance: In a message with three attachments, Focus attachment strip focuses the first chip, Next attachment twice focuses the third, Open attachment opens it in its default app, and Leave attachment strip returns focus to the body with no chip focused; each command is run once by its 09 key and once from the command palette, with the same result.
- **REQ-ATT-28** Save attachment (`fini.attachment.save`) on a focused chip saves that attachment to the last-used save folder without a panel, using the numbered-suffix collision rule, and Save attachment as… in the chip's context menu opens a save panel. Keys: see `09-keyboard-commands.md`.
  Acceptance: With the last-used folder set to a test folder already containing `a.pdf`, Save attachment on a chip named `a.pdf` writes `a (2).pdf` there with no panel shown and a toast naming the path; choosing Save attachment as… from the chip's context menu shows a save panel.
- **REQ-ATT-29** Copy attachment (`fini.attachment.copy`) on a focused chip puts a decrypted copy of the file on the pasteboard as a file URL in the per-session decrypt directory. Keys: see `09-keyboard-commands.md`.
  Acceptance: After Copy attachment on a PDF chip, pasting in a Finder window creates the PDF there with SHA-256 matching the provider's bytes, and the pasteboard URL is not under the cache directory.
- **REQ-ATT-30** Reveal attachment in Finder (`fini.attachment.reveal`) shows the most recent saved copy of the attachment in Finder, and is disabled when no saved copy exists at its recorded path. Keys: see `09-keyboard-commands.md`.
  Acceptance: Reveal attachment in Finder is disabled on a never-saved chip; after Save attachment, it selects the saved file in a Finder window; after that file is deleted, it is disabled again.
- **REQ-ATT-31** In the attachment library, Show source message (`fini.attachment.show_source`) opens the source message of the selected row in the reader, and Show duplicate messages (`fini.attachment.show_duplicates`) on a de-duplicated row lists every message that contains the file. Keys: see `09-keyboard-commands.md`.
  Acceptance: On a row marked "in 4 messages", Show duplicate messages lists four messages and Open on the third opens it; Show source message on any row opens its newest source message with the attachment chip focused.
- **REQ-ATT-32** A week-one spike proves, from a GPUI window, that Quick Look is driven through responder-chain methods added to GPUI's window class and that an outbound file-promise drag starts from GPUI's `NSView`, and records the result in `docs/spikes/attachments-platform.md`.
  Acceptance: The spike document shows, in a GPUI window: Quick Look attachment on a chip shows the Quick Look panel and the panel steps items; dragging a chip to Finder delivers the file through `NSFilePromiseProvider`; and it names the approach used (runtime methods or GPUI patch) for each.
- **REQ-ATT-33** No plaintext attachment bytes are ever written under the attachment cache directory; every hand-off (Quick Look, open, open with, drag out, copy, Add to Calendar) uses a decrypted copy in the `0700` per-session temporary directory or the user's chosen destination.
  Acceptance: After performing each of the six operations on a PDF with a unique text string, `grep -r` for that string over the cache directory finds nothing, and each decrypted copy's parent directory has mode `0700`.
- **REQ-ATT-34** The dangerous-type list ships as a data file covering at least the macOS and Windows extensions listed in this file, and every listed extension is marked dangerous.
  Acceptance: A unit test iterating `risk-types.toml` creates an attachment for each extension, including `.scr`, `.lnk`, `.hta`, `.workflow`, `.inetloc` and `.img`, and each is classified dangerous.
- **REQ-ATT-35** Password-protected archives and archives whose listing cannot be read are marked caution with the reason "encrypted archive: contents cannot be checked".
  Acceptance: A password-protected `.zip` and a `.7z` with encrypted headers each show an amber marker with that reason in the chip tooltip and the library row.
- **REQ-ATT-36** HTML and SVG attachments are previewed through Fini's sanitiser and renderer with remote content blocked, never through Quick Look, and their thumbnails are type icons.
  Acceptance: Previewing an `.html` attachment and an `.svg` attachment that each reference a remote image and a remote stylesheet produces zero outbound requests in a network capture, and no Quick Look process loads either file.
- **REQ-ATT-37** (Milestone: Later, local-index milestone.) Text is extracted from PDF, DOCX, XLSX and PPTX attachments only in the sandboxed `fini-extract` helper, with no network or file access, input at most 50 MB, output at most 2 MB, a 10 s time limit and a 512 MB memory limit, and the OOXML reader has a fuzz target run in CI.
  Acceptance: In the Later build, extracting a test PDF returns its text; a 60 MB PDF is refused; a PDF crafted to loop is killed after 10 s and recorded as "text not extracted"; the helper's attempt to open a network socket fails under its sandbox; and the OOXML fuzz target runs 10 minutes in CI without a crash.
- **REQ-ATT-38** An attachment on a message that fails DMARC, or on a message waiting in the Screener from a first-time sender, has its risk level raised one level (none to caution, caution to dangerous), with the reason shown. The reader's chip carries the level in its colour and icon and the reason in its tooltip.
  Acceptance: A plain PDF on a DMARC-fail fixture shows caution with "raised: sender failed DMARC"; a `.docm` on a Screener fixture shows dangerous with "raised: first-time sender in Screener"; accepting that sender returns the `.docm` to caution.
- **REQ-ATT-39** A reader attachment chip opens on click: Open with the default app, through the REQ-ATT-12 confirmation for a dangerous file; the clicked chip takes focus, so `Space` is Quick Look and `Enter` opens it again (D166); a right-click opens the REQ-MNU-11 attachment menu for that chip, listing only the items that act today. The chips and their bytes come from the message's raw source already in memory, with no download. When the source is not here, the command (Open, Open With, Quick Look, Save, Save All, Copy) fetches it, the reader says "Downloading…" under the message, and the command then runs if that message is still open; a fetch that fails says "Could not download" and the file's name in the banner, as do a file that could not be opened or saved. An unnamed `text/calendar` part is labelled "Calendar invite", drawn with the calendar icon, and handed off as `invite.ics` (D181).
  Acceptance: On a fixture Teams-style invite with a PDF, the chips read "Calendar invite" (calendar icon) and "agenda.pdf", and the `cid:` logo is not a chip; clicking the PDF chip opens a file whose bytes equal the raw part's, with no provider request, and the context is AttachmentStrip; `Space` then shows Quick Look and `Enter` opens it again; clicking a `.command` chip shows the confirmation and opens nothing until "Open anyway"; right-click shows Quick Look, Open, Open With, Save to Downloads, Save As…, Save All Attachments…, Copy, and Copy puts the file on the pasteboard. With the source missing, Open on `notes.txt` makes one provider request and then opens it, a `.command` file still asks first, nothing opens once another message is open, and offline the banner says "Could not download notes.txt".
- **REQ-ATT-40** A list row shows a paperclip when any message of its thread carries a real file, and a small calendar icon when one carries a calendar invite. A real file is any attachment part except a calendar invite (`text/calendar`, `application/ics` or a `.ics` name), an image the HTML draws by `cid:`, and an inline image; a `winmail.dat` counts the files inside it by the same rule; cloud links are not parts and never count. Live mail gets the count from each message's source as sync loads it (D181).
  Acceptance: A fixture invite with no other parts shows the calendar icon and no paperclip; the same invite with a PDF shows the paperclip; a message with only a signature `cid:` image and an inline logo shows neither; a `winmail.dat` holding a DOCX and an `.ics` counts one file and an invite; an empty `winmail.dat` counts none; a body with a Google Drive link counts none.

- **REQ-ATT-41** (Milestone: calendar stages, D182.) When Google won't tell the organiser (the event was added with Add to Google Calendar), an answered invite card offers Email my answer, which sends the organiser one iTIP `REPLY` with the user's answer, only on a human click and through the undo-send hold. If the reply can't be built, nothing is sent and Fini says so (D235).
  Acceptance: After Yes on an imported fixture invite the outbox is empty and the card offers Email my answer; a click holds exactly one message to the organiser whose `text/calendar` part has `METHOD:REPLY`, the invite's `UID` and only the user's `ATTENDEE` with `PARTSTAT=ACCEPTED`; Undo inside the hold, also after a relaunch, sends nothing, opens no draft and offers Email my answer again; the card shows the organiser's address before the click; an `ORGANIZER` holding two addresses offers no email; a held answer accepted by the provider after a relaunch is not offered again; the MCP tool list has no such tool.
