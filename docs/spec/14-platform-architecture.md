# 14 — Platform and architecture

Prefix: **PLT**. Sources of truth: `docs/GOAL-BRIEF.md`, `docs/VISION.md`, `docs/spec/decisions.md`. This file owns the **crate layout and the process model** (D31). Related: `08-agents-mcp.md` (the MCP tool contract), `11-menus.md` (menu content), `15-security-privacy.md` (owns transport, consent, the store's encryption, credentials and `HumanCaller`; D30–D32), `16-roadmap.md` (when Windows ships).

## Context

Fini is a Rust + GPUI app. It ships on macOS first with a native feel, and the architecture keeps a Windows build possible from day one. This file fixes the crate layout, states what GPUI provides and what Fini must build itself (each claim checked against GPUI's source), and specifies these system integrations:

- credentials
- notifications
- the dock badge
- the default mail handler
- the login item and background running
- the menu bar extra
- sandboxing
- signing and notarisation
- auto-update
- the local store
- offline behaviour
- performance budgets

### What GPUI is today (checked against tag `v0.3.0`)

Every GPUI fact in this section was read from the source of `zed-industries/gpui` at tag **`v0.3.0`** (commit `531fd5d`, the tag's tarball), on 10 December 2026. Paths below are relative to that tag. Anything this file could not find there is assigned to `fini-platform`, not assumed.

- **Repository and licence.** GPUI lives in its own repository, `zed-industries/gpui`. `crates/gpui/Cargo.toml` declares `version = "0.3.0"` and `license = "Apache-2.0"`.
- **Crates at the tag** (`crates/`): `gpui`, `gpui_macros`, `gpui_platform`, `gpui_platform_apple`, `gpui_platform_ios`, `gpui_platform_linux`, `gpui_platform_macos`, `gpui_platform_web`, `gpui_platform_windows`, `gpui_renderer_d3d11`, `gpui_renderer_wgpu`, `gpui_scheduler`, `gpui_shared_string`, `gpui_util`, plus the support crates `bench_metrics`, `http_client`, `refineable` and `sum_tree`.
  - The per-platform backends are `gpui_platform_<os>`. The older names `gpui_macos`, `gpui_windows`, `gpui_linux` and `gpui_d3d11` (seen in Zed issues and third-party forks) do not exist at this tag.
  - Apps depend on `gpui` and `gpui_platform`, and `gpui_platform` selects the backend crates.
- **Renderers.** macOS uses Metal (`crates/gpui_platform_apple/src/metal_renderer.rs`, shared with iOS). Windows uses `gpui_renderer_d3d11`, an optional default feature of `gpui_platform_windows` (`d3d11` in `crates/gpui_platform_windows/Cargo.toml`). Linux and web use `gpui_renderer_wgpu`.
- **Zed on Windows.** Zed has shipped a stable Windows build since 15 October 2025, using DirectX 11 and DirectWrite, and it requires a DirectX 11 GPU.

| Capability | macOS | Windows | What Fini must add |
|---|---|---|---|
| Windows, titlebar, traffic lights, full screen, multi-window | GPUI `WindowOptions` (`crates/gpui/src/platform.rs`) | GPUI | Nothing |
| Main menu bar | `App::set_menus` (`crates/gpui/src/app.rs`) builds a real `NSMenu` with key equivalents from the keymap (`crates/gpui_platform_macos/src/platform.rs`, `fn set_menus`) | `set_menus` only **stores** the menus (`crates/gpui_platform_windows/src/platform.rs`, `fn set_menus`); nothing is drawn | Windows: a GPUI-drawn menu in the title bar, as Zed does (`11-menus.md`) |
| Dock menu / Jump List | `App::set_dock_menu` (`crates/gpui/src/app.rs`), implemented in `crates/gpui_platform_macos/src/platform.rs` | Implemented as a Jump List (`crates/gpui_platform_windows/src/destination_list.rs`). Only `MenuItem::Action` entries are accepted; submenus and separators are rejected | Windows: Dock-menu content limited to plain actions (`11-menus.md`) |
| Context menus | Drawn by GPUI and `gpui-component`, not `NSMenu` | Same | Native look matched in styling (`13-appearance.md`) |
| Text input and IME | `InputHandler` (`crates/gpui/src/platform.rs`) and `EntityInputHandler` (`crates/gpui/src/input.rs`) bridge to `NSTextInputClient`. There is no native text view, so spell check, autocorrect and the Services menu are **not** free | Same, via the Windows text services | Spell check through `NSSpellChecker` in `fini-platform` (`05-compose.md`). Editing widgets from `gpui-component` |
| Accessibility | AccessKit: `accesskit` in `crates/gpui/Cargo.toml`, `accesskit_macos` in `crates/gpui_platform_macos/Cargo.toml`. VoiceOver focus tracking was fixed in November 2026 (zed#67087), and accessibility identifiers are exposed (zed#61925). Every element still needs roles and labels from the app | `accesskit_windows` (`crates/gpui_platform_windows/Cargo.toml`) | Fini labels every control and list row, and runs a VoiceOver pass per milestone |
| System notifications | `App::show_system_notification`, `dismiss_system_notification` and `on_system_notification_response` (`crates/gpui/src/app.rs`); `SystemNotification { tag, title, body, actions }` (`crates/gpui/src/platform.rs`). The macOS backend (`crates/gpui_platform_macos/src/system_notifications.rs`) uses `UNUserNotificationCenter`, registers a `UNNotificationCategory` per action set, and asks for authorisation lazily, only from `show()`, the first time a notification is posted (`request_authorization()`, called at `system_notifications.rs` line 206). Registering the response callback (`on_response`) only installs the `UNUserNotificationCenter` delegate and does not prompt. Outside an app bundle it logs "not running from an app bundle" and posts nothing. **There is no API to read the authorisation status** | Toasts (`crates/gpui_platform_windows/src/system_notifications.rs`). An unpackaged process gets an AppUserModelID from `App::set_app_identity` (`SetCurrentProcessExplicitAppUserModelID`, `crates/gpui_platform_windows/src/platform.rs`) | Posting uses GPUI. Requesting authorisation at the end of onboarding (`requestAuthorizationWithOptions:completionHandler:`), reading the permission status (`getNotificationSettingsWithCompletionHandler`) and opening System Settings are in `fini-platform` (REQ-PLT-07). Notifications need the bundled, signed app (Limitations) |
| Credentials | `App::write_credentials` / `read_credentials` exist, but the macOS implementation (`crates/gpui_platform_apple/src/keychain.rs`) writes `kSecClassInternetPassword` items with no access group and no `kSecAttrAccessible` class | `CredWriteW`; blobs over `CRED_MAX_CREDENTIAL_BLOB_SIZE` (2,560 bytes) are refused (`crates/gpui_platform_windows/src/platform.rs`) | **Not used.** 15 REQ-SEC-01 requires the data-protection keychain with a Team-ID access group, so `SecretStore` is implemented in `fini-platform` (REQ-PLT-06) |
| URL schemes and `open_urls` | `App::register_url_scheme` and `App::on_open_urls` (`crates/gpui/src/app.rs`) | `register_url_scheme` returns the error "register_url_scheme unimplemented" (`crates/gpui_platform_windows/src/platform.rs`) | Making Fini the *default* mailto handler on both platforms, and Windows protocol registration, in `fini-platform` (REQ-PLT-10) |
| Quick Look | `Window::preview_file` and `Window::can_preview_files` (`crates/gpui/src/window.rs`), backed by `QLPreviewPanel` (`crates/gpui_platform_macos/src/quick_look.rs`) | The default trait method is a no-op (`crates/gpui/src/platform.rs`, `fn preview_file`) | A Windows preview fallback (`06-attachments.md`) |
| Dock badge, menu bar extra (status item), login item, power state | **none**: no `dockTile`, `NSStatusItem` or `SMAppService` anywhere at the tag | **none** | `fini-platform`, using `objc2` on macOS and the `windows` crate on Windows |
| Local IPC for MCP (Unix socket peer credentials, named pipe with DACL) | none | none | `fini-platform` (REQ-PLT-03) |
| HTML email rendering | none | none | The week-one spike: Blitz vs WKWebView (`04-reading-rendering.md`) |

## Crate layout

GPUI is pinned at the workspace root:

```toml
[workspace.dependencies]
gpui = "0.3"
gpui_platform = "0.3"
```

```
fini/
  crates/
    fini-app        bin "fini-app" (named `Fini` inside Fini.app by packaging; D123): GPUI views, keymap, menus. The only crate that depends on gpui and gpui_platform
    fini-cli        bin "fini": `fini mcp` stdio relay (15 D6), `fini doctor`, `fini open <mailto>`
    fini-sendd      bin "fini-sendd", shipped inside the helper app FiniSendHelper.app: Gmail send-later (D33,
                      REQ-PLT-25, REQ-PLT-27). Links fini-send and fini-store, never fini-mcp
    fini-core       domain types, actions (triage, labels, drafts), event log, undo stack, the `SecretStore` and
                      `SendProvider` traits (declarations only), the `Caller` capability (15 D5). No IO, no gpui, no tokio
    fini-store      SQLCipher via `rusqlite` (feature `bundled-sqlcipher`), migrations, single-writer actor,
                      encrypted blob cache (15 REQ-SEC-05, REQ-SEC-06), and the FTS5 search tables (D60, 07)
    fini-sync       sync scheduler, outbox replay of label operations, backoff, per-account status
    fini-provider   `trait Provider` (read, sync, labels, drafts; no send method) and the unified label/folder model
    fini-gmail      Gmail REST provider: history.list incremental sync, batchModify, drafts. No send code
    fini-http       how long Fini waits for a provider: one limit on silence for every request (REQ-PRV-44)
    fini-send       the only send code: `SendProvider` implementations for Gmail, and later Graph, SMTP and JMAP.
                      Entry points require 15's `HumanCaller` (D32)
    fini-mime       mail-parser + mail-auth wrapper, HTML→text, header model
    fini-render     HTML email rendering, chosen by the week-one spike
    fini-rules      the engine for 03's deterministic classification stages (08)
    fini-mcp        MCP protocol, tools, scopes, pause, audit (08). Transports as 15 specifies, with no OS code of its own
    fini-agent      built-in inbox agent: OpenAI-compatible and Anthropic clients
    fini-platform   trait PlatformServices + macos.rs / windows.rs / stub.rs. objc2 and windows-rs live only here
    fini-imap, fini-graph, fini-jmap   later providers behind fini-provider (their send halves go in fini-send)
```

`PlatformServices` covers:

- the `SecretStore` implementation (Keychain; Credential Manager)
- the badge
- the status item
- the login item
- the `fini-sendd` launch agent
- the default mail handler and Windows protocol registration
- power state and App Nap assertions
- spell check
- the notification permission status
- local IPC: a Unix socket with `getpeereid`, or a named pipe with a current-user DACL and a client-token SID check

These dependency rules are checked in CI (REQ-PLT-01, REQ-PLT-24):

- `fini-core` depends on neither `gpui`, `gpui_platform` nor `tokio`.
- Only `fini-app` depends on `gpui` or `gpui_platform`.
- Among workspace crates, only `fini-platform` depends directly on `objc2*` or `windows*`.
- `fini-send` may be depended on only by `fini-app` and `fini-sendd`.
- `fini-core` and `fini-provider` do not depend on `fini-send`.
- No crate reachable from `fini-mcp` or `fini-agent` depends on `fini-send` or implements `SendProvider`.
- `fini-sendd` does not depend on `fini-mcp` or `fini-agent`.
- No workspace crate depends on `tantivy` (D60).

## Process model

Fini is **one process**: the GPUI app hosts sync, rules, MCP and the inbox agent, and the window can close while the process lives on (REQ-PLT-11, REQ-PLT-12). `fini-cli` is a short-lived relay, not a second owner of state.

**The one exception is `fini-sendd` (D33; its store-access and packaging model is D85).** It exists only so that Gmail send-later still fires when the user has quit Fini. It is not a second always-on writer. Its store access works like this:

- **One writer at a time, enforced by a lock.** The store directory holds `writer.lock`. The app takes an exclusive `flock` on it at launch and holds it for its whole life. `fini-sendd` takes the same lock non-blocking. If the lock is held, the app is running and sends due messages itself, so `fini-sendd` exits at once without opening the store.
- **Narrow access.** With the lock in hand, `fini-sendd` opens the store (SQLCipher key from the `SecretStore`, 15 D1), reads only the scheduled-send queue and the drafts it references, and sends the due ones through `fini-send`. It writes the results (sent, failed or overdue) to the queue and to the event log, releases the lock and exits. While another store is taking the place of this one (decisions.md D271), it opens nothing and sends nothing.
- **Packaging.** `fini-sendd` is not a bare executable. The restricted `keychain-access-groups` entitlement it needs to read the account token and the store key from the shared access group (15 D1) is honoured only for code with an embedded provisioning profile. So it ships as a helper app, `Fini.app/Contents/Library/LoginItems/FiniSendHelper.app`, with its own bundle identifier, its own `Contents/embedded.provisionprofile`, and the same `keychain-access-groups` value as Fini (REQ-PLT-27).
- **Launch.** The helper is registered with `SMAppService` as a launch agent: `SMAppService.agent(plistName:)` with a plist in `Fini.app/Contents/Library/LaunchAgents/` whose `BundleProgram` is `Contents/Library/LoginItems/FiniSendHelper.app/Contents/MacOS/fini-sendd`, and a launchd `StartInterval` of 60 s. It is registered only while at least one Gmail scheduled send exists, and unregistered when the queue empties.
- **Hand-over.** On launch the app takes the lock before it reads or writes anything in the store directory: settings, windows, Outbox, kept drafts and the database. While another process holds it, the app starts nothing. It tries again until it gets the lock, however long that takes, and then starts as usual. After 6 s a small window says "Waiting for Fini to finish…". The holder is a `fini-sendd` run, or a Fini that is ending: that one may take 5 s to save drafts (REQ-CMP-56), so the line comes just after, and its words are true for both. If the lock cannot be tried at all (no rights on the folder, a read-only disk), the app starts nothing either and keeps trying, but the window comes at once and says "Fini can't open its folder in Application Support." with the system's reason. Quitting, or closing that window, ends the waiting app and writes nothing. A notification clicked during the wait opens its mail after the start. Without the wait, a second Fini would show an empty inbox and write its older copy of the Outbox over the first one's, which could bring a sent message back.
- **Overdue messages.** These follow 05 REQ-CMP-33: `fini-sendd` never sends a message more than 15 minutes overdue, and leaves it for the app to ask about.

## Decisions

| Decision | Chosen | Rejected, and why |
|---|---|---|
| UI toolkit | GPUI 0.3 (`gpui`, `gpui_platform`) with `gpui-component` | **Tauri/WebView**: not native, slower, against the Superhuman-grade feel. **SwiftUI with a Rust core**: no path to Windows, and two languages. **egui/iced**: weaker text and IME support, and less proven in a shipping product than GPUI is in Zed |
| Process model | One process; the window can close while it lives on. A CLI relay. `fini-sendd` as the single stated exception, under a writer lock (D33) | **A separate always-on daemon and a UI client**: two writers to the store or an IPC layer, and changes no longer appear live. **Gmail send-later only while the app runs**: D33 chose a helper so quitting does not silently drop a scheduled send |
| Distribution | Developer ID, outside the Mac App Store, **not sandboxed**, hardened runtime on (D26) | **Mac App Store and the App Sandbox**: the `fini` CLI relay launched by other tools' agent hosts, launching the app hidden from that relay, and a well-known socket path outside the container all fight the sandbox. The updater and Keychain work either way |
| Auto-update, macOS | Fini's own updater, ported from Allele's (D156): the GitHub release list, sha256 plus Developer ID signature checks, and a swap at quit | **Sparkle 2** (the first choice, D38): needs an EdDSA key, an appcast and a framework in the bundle, where the Developer ID signature already authenticates a release and Allele's updater is proven on the same team. **Velopack on macOS**: one tool for both platforms, but less native update UX and .NET tooling in the build. **A hand-written updater (Zed-style)**: code we would own forever |
| Auto-update, Windows | Velopack (Rust crate, installer and delta packages) | **MSIX with App Installer**: package identity helps badges and toasts but complicates the unpackaged build that GPUI apps use. Revisit when Windows ships |
| Credential store | 15's `SecretStore` trait, declared in `fini-core` and implemented in `fini-platform`: the data-protection Keychain on macOS, Credential Manager split across numbered entries on Windows (15 D1, REQ-SEC-03) (D84) | **GPUI's `write_credentials`**: it writes internet-password items with no access group or accessibility class, which fails REQ-SEC-01, and on Windows it refuses blobs over 2,560 bytes. **The `keyring` crate**: no control over the access group. **Secrets in the store**: rejected outright |
| Local store | SQLCipher through `rusqlite` (`bundled-sqlcipher`), WAL, one writer actor and a pool of read connections. Bodies are zstd-compressed and then AES-256-GCM sealed in a blob cache (15 REQ-SEC-05, REQ-SEC-06) | **Plain bundled SQLite**: fails REQ-SEC-05. **sled/redb**: no SQL. **Maildir on disk**: no good for queries, and unencrypted |
| Search index | SQLite FTS5 tables inside the SQLCipher store, in `fini-store` (D60, which replaces D9; 07 REQ-SRC-14). No separate index files | **tantivy behind a custom encrypted `Directory`**: a second crypto layer, store and wipe path (D60's reasoning in 07). **Plain FTS5 in an unencrypted database**: fails 15 REQ-SEC-05 |
| Notifications | GPUI `show_system_notification` for posting and responses. `fini-platform` for the permission status, because GPUI has none (D83) | **`fini-platform` for everything**: duplicates a working GPUI path that already uses `UNUserNotificationCenter` and Windows toasts |
| Performance gating | Budgets that a machine can measure (REQ-PLT-19, REQ-PLT-21, REQ-PLT-22) are a **required CI check** on a named self-hosted Apple Silicon runner. Display-dependent budgets (REQ-PLT-20) are a **per-milestone manual run** on named hardware (D86) | **Everything in CI on GitHub-hosted runners**: they are virtual machines with no ProMotion panel and no stable GPU timing, so frame budgets would be noise. **Everything manual**: regressions land unnoticed between milestones |
| Minimum OS | macOS 13 Ventura (`SMAppService`, `NSWorkspace.setDefaultApplication`) and Windows 10 22H2 (D28) | **macOS 12**: would need the deprecated `SMLoginItemSetEnabled` and `LSSetDefaultHandlerForURLScheme` |
| Menu bar extra | An `NSStatusItem` from `fini-platform`, whose popover is a GPUI `PopUp` window | **A tray-only app with no Dock icon**: hides a primary app. It remains an opt-in setting |

## Requirements

### Workspace and portability

- **REQ-PLT-01** The repository is a Cargo workspace with the crates listed in "Crate layout", with `gpui = "0.3"` and `gpui_platform = "0.3"` pinned in `[workspace.dependencies]`. CI enforces the dependency rules: only `fini-app` depends on `gpui` or `gpui_platform`, only `fini-platform` depends directly on `objc2*` or `windows*` among workspace crates, and `fini-core` depends on none of `gpui`, `gpui_platform` and `tokio`.
  Acceptance: A CI job on the macOS host runs `cargo tree --workspace -e normal -i gpui --depth 1`, `cargo tree --workspace -e normal -i gpui_platform --depth 1`, `cargo tree --workspace --target aarch64-apple-darwin -e normal -i objc2 --depth 1` and `cargo tree --workspace --target x86_64-pc-windows-msvc -e normal -i windows --depth 1`. It filters each output to workspace members (names from `cargo metadata --no-deps`), and fails if any workspace crate other than the allowed one is a **direct** dependent. Third-party crates and `gpui`'s own backends on the inverse path are ignored. Adding `gpui` to `fini-core`, or `windows` to `fini-mcp`, makes the job fail; the unmodified workspace passes.
- **REQ-PLT-02** Fini is macOS-only for now (D131): CI has no Windows job, but every local test run on the Mac type-checks all non-UI crates for the Windows MSVC target, so a Windows build stays possible. CI skips that check (D132).
  Acceptance: The CI workflow has no `windows` job; on the Mac, `cargo test -p fini-platform --test windows_ci` (also run by `scripts/m1-check.sh`) runs a `cargo check` of every crate but fini-app for the Windows MSVC target and it succeeds; with `CI` set, the test skips the check.
- **REQ-PLT-03** All OS integration goes through `fini_platform::PlatformServices`: the `SecretStore` implementation, badge, status item, login item, the `fini-sendd` launch agent, default mail handler, power state, spell check, notification permission status, and local IPC. Local IPC is the Unix socket with `getpeereid` on macOS, and on Windows the named-pipe server with a current-user DACL and a client-token SID check. There is a macOS implementation and a Windows implementation of each, and a stub that returns `Unsupported` on other targets. `fini-mcp` uses local IPC only through this trait.
  Acceptance: `grep -rE "objc2|windows::|getpeereid|CreateNamedPipe" crates --include=*.rs` returns matches only under `crates/fini-platform`. A `fini-mcp` test using the stub implementation runs on Linux CI.

### GPUI on macOS

- **REQ-PLT-04** The macOS main menu is built with GPUI `App::set_menus` from the same action registry as the keymap (09 owns the bindings), so every menu item shows its current shortcut and is enabled according to the same predicate the command palette uses.
  Acceptance: Rebinding Reply from ⌘R to ⌘⇧Y in `keymap.json` changes the Message → Reply menu item's key equivalent to ⌘⇧Y without a restart. Rebinding Done from `E` to `D` changes only the hint text drawn on the Message → Done item and never registers a key equivalent (REQ-MNU-19). The Done item is greyed when no message is selected.
- **REQ-PLT-05** Every interactive element and every message-list row exposes an AccessKit role and label (a row reads as "<sender>, <subject>, <account>, <class>, unread"), and focus moves the VoiceOver cursor.
  Acceptance: With VoiceOver on, moving through the message list announces each row's label, and Accessibility Inspector shows a role and a non-empty label for every control in the main window.

### Credentials

- **REQ-PLT-06** Every secret kind listed in 15 D1 is stored only through 15's `SecretStore` trait, which `fini-core` declares and `fini-platform` implements. That covers Google, Microsoft and user-configured-IMAP refresh tokens, the BYO Google client secret, IMAP/SMTP app and server passwords, JMAP tokens, the cache root key, MCP client tokens and a remote model endpoint's API key. On macOS the implementation uses the data-protection Keychain as REQ-SEC-01 requires. On Windows a secret over 2,560 bytes is split across numbered Credential Manager entries and joined on read (REQ-SEC-03). No DPAPI blob is stored in the store, and no key for one is kept. GPUI's `write_credentials` is not used.
  Acceptance: After adding a Gmail account, the Keychain test binary finds the entry. This is the same approach as 15 REQ-SEC-01: a binary signed with Fini's Developer ID and Team ID, embedding a provisioning profile that grants Fini's `keychain-access-groups` value. It calls `SecItemCopyMatching` with `kSecClassGenericPassword`, service `Fini`, `kSecUseDataProtectionKeychain = true` and `kSecAttrAccessGroup` set to Fini's group, and gets `errSecSuccess` with the account's refresh-token item. (`security find-generic-password` cannot see data-protection items, so it is not used.) Also, `grep -a` of the store, the logs and the settings directory for the refresh-token value finds nothing. A Windows unit test writing a 4 KB secret round-trips it exactly and shows two numbered entries in `cmdkey /list`. `grep -rn "write_credentials" crates` finds nothing.

### Notifications, badge and menu bar extra

- **REQ-PLT-07** System notifications are posted through GPUI `App::show_system_notification` for Critical mail by default (other classes per D37), carry Done, Star and Open actions as `SystemNotificationAction`s, and are answered through `App::on_system_notification_response`. Notifications are on by default (D37, D54; 12 `notify.enabled` default on): Critical is Banner + sound, Important is Banner, and other classes are None. Fini registers `on_system_notification_response` at launch, which is safe because at GPUI `v0.3.0` registration does not prompt; only `show()` does. Fini chooses when the prompt appears. At the end of onboarding, when the first account has been added, `PlatformServices` requests authorisation (`UNUserNotificationCenter.requestAuthorizationWithOptions:completionHandler:` with alert and sound; on Windows nothing is needed). The prompt therefore appears before any mail can post, and GPUI's own lazy request on the first `show()` finds the decision already made and does not prompt again. Adding more accounts later does not request again. The current permission status shown in Settings comes from `PlatformServices` (`UNUserNotificationCenter.getNotificationSettingsWithCompletionHandler`; on Windows the toast notifier's setting), because GPUI exposes none. When the app is not running from a signed bundle, Settings says "Notifications need the installed Fini app" instead of failing silently.
  Acceptance: On a fresh install with default settings, no permission prompt appears before or during account sign-in, and the prompt appears once when onboarding finishes after the first account is added. After allowing it, without visiting Settings, the first Critical fixture message posts a banner with sound and an Important fixture posts a banner. Adding a second account shows no second prompt. A test build that only calls `on_system_notification_response` at launch and never posts shows no prompt. Choosing "Done" on it removes `INBOX` in Gmail without opening a window. With notifications denied in System Settings, Fini's Settings shows "Denied — open System Settings". A `cargo run` dev binary shows the "installed Fini app" message.
- **REQ-PLT-08** The Dock badge (`NSApp.dockTile.badgeLabel`, from `fini-platform`) shows the count of unread mail in the classes chosen in Settings (default: Critical + Important), clears at zero, and updates within 1 s of a change. The Windows equivalent is a taskbar overlay icon via `ITaskbarList3::SetOverlayIcon`.
  Acceptance: Marking the last unread Critical message as read clears the badge within 1 s. Three new Important messages show the badge "3".
- **REQ-PLT-09** An optional menu bar extra (`NSStatusItem`, on by default when "keep running in background" is on) shows unread Critical and Important counts, agent activity (running, paused, last action), a "Pause agents" toggle bound to 08's global pause (REQ-AGT-35), Open Fini and Quit. Its popover is a GPUI window.
  Acceptance: With the main window closed, clicking the status item opens the popover within 150 ms, showing counts that match the badge. Turning on "Pause agents" makes an MCP `mark_done` return `agents_paused` as REQ-AGT-35 specifies, and the toggle reads the same state as Settings.

### Default mail handler and login item

- **REQ-PLT-10** Fini declares `mailto` in `CFBundleURLTypes`, offers "Make Fini the default mail app" in Settings (calling `NSWorkspace.setDefaultApplication(at:toOpenURLsWithScheme:)` from `fini-platform`, which shows the system confirmation), and receives URLs through GPUI `App::on_open_urls`. A `mailto:` URL opens a compose window filled from the RFC 6068 fields (`to`, `cc`, `bcc`, `subject`, `body`), in front of the main window, which opens too if it was closed. A link that comes before Fini has started, or while it waits for `writer.lock`, opens after the start. Without an account, Add Account opens and the link waits in memory for the first account; a link whose default account is not there 15 s after the start opens from another one. At most 5 links open in 10 s. A link that macOS hands to a Fini that is ending opens nowhere: the log gets one line, without the link. On Windows, where GPUI's `register_url_scheme` is unimplemented, `fini-platform` registers the `mailto` protocol and the Default Programs capabilities and opens `ms-settings:defaultapps`, because Windows does not let apps set defaults themselves.
  Acceptance: After confirming, `open "mailto:a@x.com?cc=b@x.com&subject=Hi%20there&body=Line1%0ALine2"` opens a Fini compose window with To, Cc, Subject "Hi there" and a two-line body. On Windows, the registry shows `Fini.mailto` under `HKCU\Software\Classes` after the button is pressed.
- **REQ-PLT-11** "Open at login" registers Fini with `SMAppService.mainApp` and launches it hidden with no window when started at login, so sync, rules and MCP run in the background. The toggle reflects the real `SMAppService` status, including "requires approval" in System Settings.
  Acceptance: With the toggle on, after logging out and in, `pgrep -x Fini` shows the process, no window is open, and the status item is present. Turning the login item off in System Settings → General → Login Items makes Fini's toggle show off on its next activation.
- **REQ-PLT-12** Closing the last window keeps the process running when "Keep running in background" is on (the default, D25). Cmd-Q asks for confirmation only while agent work or an outbox send is pending (REQ-CMP-38 says which sends), and quits immediately otherwise, after unsaved drafts are saved or kept (REQ-CMP-56). Quit Fini, its key, the palette, the Dock's Quit and an update all do this, whichever window is in front and with none open (decisions.md D251). After its last saves Fini ends at once (D259).
  Acceptance: Closing the window with the setting on leaves the process alive and the MCP socket answering. Cmd-Q with an empty outbox and no unsaved draft quits within 1 s with no dialog.

### Distribution and updates

- **REQ-PLT-13** Release builds are signed with a Developer ID Application certificate with hardened runtime enabled, embed the Developer ID provisioning profile that 15 D1 requires for the Keychain access group, and are notarised with `notarytool` and stapled. The `fini` CLI and `FiniSendHelper.app` (with its own embedded profile, REQ-PLT-27) inside the bundle are signed with the same identity.
  Acceptance: `spctl -a -vv Fini.app` reports "accepted, source=Notarized Developer ID". `codesign -dv --verbose=4` on `Fini.app`, `Contents/Helpers/fini` and `Contents/Library/LoginItems/FiniSendHelper.app` shows the hardened runtime flag and the same Team ID. `Contents/embedded.provisionprofile` exists.
- **REQ-PLT-14** Fini updates itself from GitHub Releases (D38, D156), over HTTPS. A release build reads the release list at `https://api.github.com/repos/devergehq/fini/releases?per_page=10`, takes the newest release newer than itself, and downloads its `Fini-vX.Y.Z-macos.zip` and `.sha256`. It contacts only the allowed update hosts `api.github.com`, `github.com`, `objects.githubusercontent.com` and `release-assets.githubusercontent.com`. Before staging, the zip's sha256 must match, the app inside must pass `codesign --verify --deep --strict` against the requirement `anchor apple generic and certificate leaf[subject.OU] = "<Team ID>"`, and its version must equal the tag. Any failure discards the download. Fini checks a minute after launch and then daily while "Check for updates automatically" is on, and on "Check for Updates…". When an update is staged, "Check for Updates…" and a click on the update banner offer it in an alert with "Install and Relaunch" and "Later". "Install and Relaunch" quits Fini, installs the update and reopens Fini; if compose has unsaved changes or the outbox is not empty, it says so and does not quit. A staged update also installs when Fini quits, through a helper that swaps the bundle after Fini exits and leaves the installed app untouched if any step fails. It is never installed while compose has unsaved changes or the outbox is not empty. The first launch of a newer version says "Fini updated to X", once. Builds not made by the release workflow, and copies running translocated or from a folder the user cannot write, never update themselves.
  Acceptance: With v0.1.1 (the first release with the updater) installed in `/Applications` and v0.1.2 published, "Check for Updates…" says Fini 0.1.2 is ready and the banner says it installs at quit. Quitting with no compose open and an empty outbox, then reopening Fini, shows About Fini at 0.1.2. Choosing "Install and Relaunch" in that alert reopens Fini by itself at the new version, and that first launch shows "Fini updated to 0.1.2 · You were on 0.1.1" once; the next launch shows nothing, and a first install shows nothing. A network capture over that check and download shows connections only to the four allowed hosts. Replacing the staged zip's `.sha256` with another digest (or a zip signed by another team) makes the check fail with nothing staged, and Fini keeps running the old version. With a compose window holding text at quit, the update is not installed and the banner remains at next launch.

### Store and offline

- **REQ-PLT-15** The store is a SQLCipher database (`rusqlite` with `bundled-sqlcipher`, keyed as 15 REQ-SEC-05 specifies) in WAL mode at `~/Library/Application Support/Fini/fini.db`. It is written by exactly one writer, enforced in-process by the writer actor and across processes by `writer.lock` (Process model). Migrations are embedded in the binary and run at start-up. Message bodies are stored as RFC 5322 blobs under `~/Library/Caches/Fini/blobs/<account>/`, compressed with zstd and then sealed with AES-256-GCM under the key 15 REQ-SEC-06 derives. They are evicted after a configurable age (default 180 days) while metadata is kept. When part of the store can't be read, Fini lists all mail that can be (decisions.md D250), and a change that can't be saved there holds up no other (D253). What can't be read is taken neither for missing nor for empty; if it lasts, the account says that Fini couldn't sync it (D254).
  Acceptance: Through Fini's keyed connection, `PRAGMA journal_mode` returns `wal`. Stock `sqlite3 fini.db ".tables"` fails with "file is not a database". `zstd -d` on any blob file fails, and `strings` over the blob directory finds no known subject. Deleting the blob cache and reopening a thread re-fetches its body from Gmail. A test that opens a v1 database with v2 code migrates it with no data loss.
- **REQ-PLT-16** Offline, every read view works from the cache, and triage actions (done, star, labels, undo) apply locally at once and are queued in a durable outbox of idempotent label operations. The outbox is replayed in order on reconnect. What was pressed in Fini counts when it reaches Gmail, also if the same label was changed at Gmail meanwhile. What it can't take is not done, and what waits for it stays where it is saved (decisions.md D255).
  Acceptance: With networking off, Done on 5 messages removes them from the list at once, the account shows "Offline · 5 pending", and after reconnecting Gmail shows the 5 messages without `INBOX` within 60 s.
- **REQ-PLT-17** A send attempted offline goes into a visible Outbox, from which it can be cancelled until it is sent. It is sent on reconnect only if it is less than 24 hours old; otherwise it waits for the user to confirm.
  Acceptance: A message sent offline appears in Outbox and can be cancelled from there. After reconnecting within 24 hours it is sent and appears in Gmail Sent. A message queued more than 24 hours ago shows "Send now?" instead of being sent.
- **REQ-PLT-18** Each account shows an explicit state: `syncing`, `up to date`, `offline`, `auth expired` or `error <reason>`. A dead token shows a one-key re-auth prompt instead of a silent retry loop. A fault in Fini that stops one account's sync does not stop the others: that account is read again from the store and tried again by itself, after 1 s, then 2 s, 4 s and so on up to 5 minutes, or at once when the user refreshes; what the user decided and the changes that wait are kept, and the log names the place in the code, never the mail (D214).
  Acceptance: Revoking Fini's access in the Google account page makes that account show the re-authenticate prompt within one poll interval, and other accounts keep syncing. With a test provider that panics for one account, the other account's new mail still arrives in the same pass, and the first account syncs again once the panics end.

### Performance budgets

Fixture for every budget: 4 accounts, 50,000 cached messages, 2,000 in the inbox views, generated by `cargo run -p fini-bench --bin fixture`. **All budgets are measured with SQLCipher on (including its FTS5 tables) and the encrypted blob cache**, exactly as shipped.

**Cold start** means:

1. Kill any Fini process (`pkill -x Fini`) and wait for it to exit.
2. Run `sudo purge` to drop the file cache.
3. Launch the release binary.

There is no reboot.

Two tiers (D86):

| Tier | Budgets | Where | Gate |
|---|---|---|---|
| **CI-gated** | REQ-PLT-19, REQ-PLT-21, REQ-PLT-22 | Self-hosted runner `fini-bench-m1`: a Mac mini M1, 8 GB, macOS 15, with a logged-in GUI session and a 60 Hz display (or HDMI dummy plug), passwordless `sudo` for `purge` | `cargo bench -p fini-app --bench budgets` is a **required check** on `main` |
| **Manual, per milestone** | REQ-PLT-20 | A 14-inch MacBook Pro (Apple Silicon, 120 Hz ProMotion), macOS 15, on power, run by the milestone owner | Results committed to `bench/manual/<milestone>.json` before the milestone is tagged. Not a CI check |

- **REQ-PLT-19** From a cold launch, the first window is visible within 300 ms (p50), and the unified inbox is interactive, populated from the cache, within 500 ms (p50) and 800 ms (p95). *CI-gated.*
  Acceptance: On `fini-bench-m1`, the budget benchmark performs 20 cold launches as defined above and reports `cold_start_window_visible_p50 ≤ 300ms`, `cold_start_interactive_p50 ≤ 500ms` and `cold_start_interactive_p95 ≤ 800ms`, from `os_signpost` intervals. A regression past any bound fails the required check.
- **REQ-PLT-20** The message list is virtualised (`uniform_list`). Scrolling continuously through 10,000 rows renders at the display's refresh rate, with at most 1% of frames over 8.3 ms on a 120 Hz ProMotion display and no frame over 16.7 ms at 60 Hz. *Manual, per milestone.*
  Acceptance: On the named 14-inch MacBook Pro, a 10-second automated fling over 10,000 rows, run once at 120 Hz and once with the display set to 60 Hz, records frame times through GPUI's frame signposts. `bench/manual/<milestone>.json` shows at most 1% of frames over 8.3 ms at 120 Hz and zero frames over 16.7 ms at 60 Hz, with the machine model, OS build and Fini commit.
- **REQ-PLT-21** From a key press to the visible result of a local action (Done, Star, next/previous message, Undo) takes at most 16 ms, independent of the network. Opening a cached plain-text thread takes at most 50 ms, and a cached HTML thread at most 150 ms. *CI-gated.*
  Acceptance: On `fini-bench-m1`, signpost intervals in the budget benchmark show `key_to_paint_p95 ≤ 16ms`, `open_text_thread_p95 ≤ 50ms` and `open_html_thread_p95 ≤ 150ms`.
- **REQ-PLT-22** Resident memory stays at or below 300 MB with the window open and at or below 150 MB with every window closed (excluding any local model server, which is a separate process). Average CPU stays at or below 1% when idle with sync polling active against the test provider. *CI-gated.*
  Acceptance: On `fini-bench-m1`, after a 30-minute idle run of the fixture, `footprint` reports ≤ 300 MB with the window open and ≤ 150 MB after closing it. The difference in Fini's cumulative CPU time (`ps -o cputime`) over the run, divided by wall time, is ≤ 1%.

### Diagnostics

- **REQ-PLT-23** Logs go through `tracing` to rotated files in `~/Library/Logs/Fini/` (7 files of 10 MB each). Message bodies, tokens and email addresses are redacted by default. `fini doctor` prints the versions (including the resolved `gpui` version), account states, socket status, store size and last sync per account.
  Acceptance: After a day's use, `grep -E "@|ya29\.|1//"` over the log directory finds no email addresses or Google token prefixes, and `fini doctor` exits 0, prints `gpui 0.3.x`, and prints one status line per account.

### Never-send crate graph

- **REQ-PLT-24** CI enforces the never-send crate graph (D32, 08 REQ-AGT-10, 15 REQ-SEC-20):
  - `fini-gmail` and `fini-provider` contain no send code, and the `Provider` trait has no send method.
  - `SendProvider` is declared in `fini-core` and implemented only in `fini-send`.
  - `fini-send` has no reverse dependents other than `fini-app` and `fini-sendd`.
  - `fini-core` and `fini-provider` do not depend on `fini-send`.
  - No crate in the normal dependency tree of `fini-mcp` or `fini-agent` depends on `fini-send` or contains an `impl SendProvider`.
  Acceptance: A CI job runs `cargo tree -p fini-mcp -e normal --prefix none` and the same for `fini-agent`, and fails if `fini-send` appears. It then greps the source of every listed workspace crate for `impl .*SendProvider for` and fails on any match. `cargo tree -i fini-send -e normal --depth 1` lists only `fini-app` and `fini-sendd`. Adding `fini-send` as a dependency of `fini-sync`, or an `impl SendProvider` in `fini-gmail`, makes the job fail.

### `fini-sendd`

- **REQ-PLT-25** `fini-sendd` is the executable of the bundled helper app `Contents/Library/LoginItems/FiniSendHelper.app` (REQ-PLT-27). It is registered through `SMAppService.agent` only while a Gmail scheduled send exists, never links `fini-mcp` (D33), and opens the store only while it holds `writer.lock`, exiting at once if the app holds it (Process model).
  Acceptance: With one Gmail message scheduled 2 minutes ahead and Fini quit, the message appears in Gmail Sent within 3 minutes of its due time and `launchctl print gui/$UID` shows the agent. With Fini running, a `fini-sendd` started by hand exits within 1 s without opening `fini.db` (verified with `fs_usage`), and the app sends the message itself. After the queue empties, the agent is no longer registered. `cargo tree -p fini-sendd -e normal` contains no `fini-mcp`.

- **REQ-PLT-27** `FiniSendHelper.app` is signed with Fini's Developer ID and Team ID, embeds its own Developer ID provisioning profile (`Contents/embedded.provisionprofile`) that authorises `keychain-access-groups` and `com.apple.application-identifier`, and declares the same `keychain-access-groups` value as `Fini.app`. So `fini-sendd` reads the account's refresh token and the store's root key from the shared data-protection access group (15 D1, REQ-SEC-01), and holds no copy of its own.
  Acceptance: `codesign -d --entitlements - Fini.app/Contents/Library/LoginItems/FiniSendHelper.app` lists a `keychain-access-groups` array equal to the one printed for `Fini.app`, and `security cms -D -i` on the helper's `embedded.provisionprofile` shows the same Team ID and access group. In the send-later fixture, a Gmail message is scheduled 2 minutes ahead, Fini is quit (`pgrep -x Fini` is empty), and the message reaches Gmail Sent within 3 minutes of its due time. The helper's log shows the token read from the shared access group with no `errSecMissingEntitlement` (-34018), The Keychain test binary from REQ-PLT-06 is entitled to Fini's access group and to a second test group under the same Team ID. It shows that no Fini item exists outside the access group. `SecItemCopyMatching` with `kSecUseDataProtectionKeychain = true`, service `Fini`, no `kSecAttrAccessGroup`, `kSecMatchLimitAll` and `kSecReturnAttributes` returns only items whose `kSecAttrAccessGroup` is Fini's group. The same query with `kSecAttrAccessGroup` set to the second test group returns `errSecItemNotFound`. With `kSecUseDataProtectionKeychain = false` (the file-based login keychain), it also returns `errSecItemNotFound`, so a release build has left no fallback item there (15 D1). `security dump-keychain` is not used, because it lists file-based keychains only.

### Search index storage

- **REQ-PLT-26** The local search index is SQLite FTS5 tables inside the SQLCipher store, owned by `fini-store` (D60, 07 REQ-SRC-14). Fini writes no separate index directory or file, and no workspace crate depends on `tantivy`.
  Acceptance: `cargo tree --workspace -e normal -i tantivy` reports no match. After indexing the fixture, `~/Library/Application Support/Fini/` contains no index directory, `strings` over every file there finds no known subject word, and a local search for that word returns the message. The REQ-PLT-21 and REQ-PLT-22 budgets pass with the FTS5 tables populated.

## Limitations and how they are overcome

| Limitation | Effect | How Fini overcomes it |
|---|---|---|
| GPUI has no native text view | No system spell check, autocorrect or Services menu in compose | `NSSpellChecker` through `fini-platform`. Compose v1 is Markdown/plain text (VISION.md), which keeps this small |
| GPUI's Windows `set_menus` draws nothing | No menu bar on Windows | A GPUI-drawn title-bar menu from the same action registry, as Zed does on Windows (`11-menus.md`) |
| GPUI's Windows Jump List accepts only plain actions | No submenus or separators in the Windows Dock-menu equivalent | `11-menus.md` keeps the Dock menu to plain actions |
| GPUI accessibility is young: AccessKit is wired in, but correctness depends on app annotations, and VoiceOver focus following was fixed only in November 2026 | Screen-reader users could be stranded | REQ-PLT-05, plus a VoiceOver pass per milestone. Bugs are reported upstream to `zed-industries/gpui` |
| GPUI has no dock badge, status item, login item or power-state API | These features would be missing | `fini-platform` implements them with `objc2` (macOS) and `windows` (Windows) |
| **System notifications need the bundled, signed app.** `UNUserNotificationCenter` works only from an app bundle, and GPUI posts nothing when the bundle identifier is missing | `cargo run` dev builds show no notifications | Settings says so (REQ-PLT-07). Developers test notifications from a signed `.app` built by `cargo bundle` with the dev signing identity |
| GPUI cannot read the notification permission status | Settings could not show "Denied" | `PlatformServices` reads it (REQ-PLT-07) |
| GPUI's credential API cannot set an access group, and refuses Windows blobs over 2,560 bytes | It cannot meet 15 REQ-SEC-01 or hold long Microsoft tokens | `SecretStore` in `fini-platform`, with Windows secrets split over numbered entries (REQ-PLT-06, 15 REQ-SEC-03) |
| GPUI's Windows `register_url_scheme` is unimplemented, and Windows does not let an app set itself as the default handler | No `mailto` registration or one-click default on Windows | `fini-platform` writes the protocol and capabilities registration and opens the Default Apps page (REQ-PLT-10) |
| WKWebView, if the rendering spike chooses it, draws above GPUI and takes key focus | Overlays and the palette cannot cover the reader | That is the week-one spike's question (`04-reading-rendering.md`). The fallback is Blitz in-scene |
| GPUI is pre-1.0, and 0.x releases can break its API | An upgrade could break the build | Pinned to `0.3` (REQ-PLT-01). Upgrades are deliberate pull requests that re-check this file's capability table against the new tag |
| SQLCipher and encrypted blobs and index add CPU | Budgets could be missed | Every budget is measured with encryption on (Performance budgets) |
| GitHub-hosted runners have no ProMotion panel and unstable GPU timing | Frame budgets cannot be gated in CI | Self-hosted `fini-bench-m1` for the CI-gated budgets. A manual per-milestone run for REQ-PLT-20 (D86) |
| Not sandboxed | Less containment if Fini is compromised | Hardened runtime, notarisation, a `0600` socket, no LAN listener, and the threat model in `15-security-privacy.md` |
| Unpackaged Windows apps lack some identity-bound features (badge notifications, some toast behaviours) | Weaker Windows shell integration | An overlay icon for the badge, and GPUI's `set_app_identity` for a toast AUMID. Revisit MSIX when Windows ships (`16-roadmap.md`) |

## Cross-file dependencies

This revision needs these changes in files 14 does not own. Each is listed for the orchestrator, and none is made here.

| File | Change | Why |
|---|---|---|
| `05-compose.md` | Send-later description and REQ-CMP-32: `fini-sendd` is the executable of the helper app `FiniSendHelper.app`, run by a launchd agent every 60 s only while a Gmail scheduled send exists and only while the app is not running. It is not a resident login item. The app sends due messages itself while it runs | D33, Process model, REQ-PLT-25 |
| `15-security-privacy.md` | D1: `SecretStore` is declared in `fini-core` and implemented in `fini-platform`, not in `fini-core` alone (which has no IO) | REQ-PLT-06, D84 |
| `15-security-privacy.md` | REQ-SEC-38 (an encrypted tantivy `Directory`) contradicts D60, which puts the index in FTS5 tables inside the SQLCipher store. Retire REQ-SEC-38 or restate it as "no index data outside the SQLCipher store" (07 lists the same change) | D60, REQ-PLT-26 |
| `15-security-privacy.md` | D5: define `HumanCaller`'s construction mechanism consistently with `fini-core` declaring `SendProvider` and never depending on `fini-send` (REQ-PLT-24) | D32 |
| `11-menus.md` | The Windows Dock-menu (Jump List) content is plain actions only. Add "Pause Agents" / "Resume Agents" (08 REQ-AGT-35) | GPUI `destination_list.rs`, D80 |
| `16-roadmap.md` | Each milestone's exit criteria include the REQ-PLT-20 manual run and its `bench/manual/<milestone>.json`, and the VoiceOver pass (REQ-PLT-05) | D86 |
| `06-attachments.md` | Quick Look preview uses GPUI `Window::preview_file`, which is a no-op on Windows; the Windows fallback stays in 06 | Capability table |

## References

- GPUI repository, tag `v0.3.0` (commit `531fd5d`) — https://github.com/zed-industries/gpui/tree/v0.3.0
  - crate list — https://github.com/zed-industries/gpui/tree/v0.3.0/crates
  - system notifications, macOS — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui_platform_macos/src/system_notifications.rs
  - system notifications, Windows — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui_platform_windows/src/system_notifications.rs
  - notification example — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui/examples/system_notifications.rs
  - Quick Look — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui_platform_macos/src/quick_look.rs and `Window::preview_file` in https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui/src/window.rs
  - Windows Jump List — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui_platform_windows/src/destination_list.rs
  - Keychain — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui_platform_apple/src/keychain.rs
  - App API (`set_menus`, `set_dock_menu`, `register_url_scheme`, `on_open_urls`, `write_credentials`, `show_system_notification`, `set_app_identity`) — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui/src/app.rs
  - Windows platform (`set_menus`, `register_url_scheme`, `write_credentials`, AUMID) — https://github.com/zed-industries/gpui/blob/v0.3.0/crates/gpui_platform_windows/src/platform.rs
- GPUI on crates.io — https://crates.io/crates/gpui and https://crates.io/crates/gpui_platform
- GPUI documentation and accessibility guide — https://gpui.rs/docs/ and https://gpui.rs/docs/accessibility
- Zed for Windows, stable release announcement (15 October 2025) — https://zed.dev/blog/zed-for-windows-is-here
- Zed Windows platform docs (DirectX 11 requirement) — https://zed.dev/docs/windows
- zed#67087, VoiceOver focus fix (closed 17 November 2026) — https://github.com/zed-industries/zed/issues/67087
- zed#61925, accessibility identifiers exposed — https://github.com/zed-industries/zed/issues/61925
- AccessKit — https://github.com/AccessKit/accesskit
- gpui-component — https://github.com/longbridge/gpui-component
- Blitz — https://github.com/DioxusLabs/blitz
- SMAppService (`mainApp`, `agent(plistName:)`) — https://developer.apple.com/documentation/servicemanagement/smappservice
- NSWorkspace setDefaultApplication — https://developer.apple.com/documentation/appkit/nsworkspace/setdefaultapplication(at:toopenurlswithscheme:completion:)
- NSDockTile — https://developer.apple.com/documentation/appkit/nsdocktile
- UNUserNotificationCenter `getNotificationSettings` — https://developer.apple.com/documentation/usernotifications/unusernotificationcenter/getnotificationsettings(completionhandler:)
- App Sandbox — https://developer.apple.com/documentation/security/app-sandbox
- Notarizing macOS software — https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution
- GitHub REST API, releases — https://docs.github.com/en/rest/releases/releases
- Velopack Rust crate — https://docs.rs/velopack
- CredWriteW — https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credwritew
- Windows Default Programs — https://learn.microsoft.com/en-us/windows/win32/shell/default-programs
- Taskbar extensions (overlay icons) — https://learn.microsoft.com/en-us/windows/win32/shell/taskbar-extensions
- MSIX overview — https://learn.microsoft.com/en-us/windows/msix/overview
- SQLite WAL — https://www.sqlite.org/wal.html
- SQLCipher — https://www.zetetic.net/sqlcipher/
- rusqlite (`bundled-sqlcipher` feature) — https://docs.rs/rusqlite
- SQLite FTS5 — https://sqlite.org/fts5.html
- mail-parser — https://docs.rs/mail-parser
- GitHub Actions self-hosted runners — https://docs.github.com/en/actions/hosting-your-own-runners
