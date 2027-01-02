//! Settings (12, SET) model, file and wiring tests: each runs a requirement's
//! Acceptance line against the settings model and the crate that consumes it.

use fini_app::settings::model::UNDO_SEND_CHOICES;
use fini_app::settings::rules::{self, Field, RuleDraft};
use fini_app::settings::schema::{self, Kind, Pane};
use fini_app::settings::store::SettingsStore;
use fini_app::settings::{keys, Settings};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::theme::{Density, ThemeMode};
use fini_core::{AccountId, Address, Label, MailClass, Message, MessageId, Ownership, ProviderKind, ThreadId};
use fini_provider::model::SendAsAlias;
use fini_rules::{AuthResults, MailItem, Pipeline};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 24 * 60 * 60 * 1000;

fn tmp(name: &str) -> PathBuf {
    let d = crate::scratch::dir().join(format!("fini-settings-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn msg(account: &str, id: &str, from: &str, subject: &str, labels: &[Label], date_ms: i64) -> Message {
    Message {
        id: MessageId::new(id),
        thread_id: ThreadId::new(format!("t-{id}")),
        account_id: AccountId::new(account),
        rfc822_id: None,
        from: Address::new(None, from),
        reply_to: vec![],
        to: vec![Address::new(None, "pat@example.com")],
        cc: vec![],
        subject: subject.into(),
        snippet: String::new(),
        date_ms,
        labels: labels.iter().cloned().collect::<BTreeSet<_>>(),
        history_id: None,
    }
}

fn two_accounts() -> Settings {
    let mut s = Settings::default();
    s.add_account("a", ProviderKind::Gmail, "sam@personal.example", "Patrick", Ownership::Mine);
    s.add_account("b", ProviderKind::Gmail, "sam@deverge.example", "Patrick (Deverge)", Ownership::Administered);
    s
}

// ---------------------------------------------------------------- SET-01

#[test]
fn set_01_eleven_panes_in_order() {
    let titles: Vec<&str> = Pane::ALL.iter().map(|p| p.title()).collect();
    assert_eq!(
        titles,
        ["General", "Accounts", "Inbox & Triage", "Agents & MCP", "Keyboard", "Appearance", "Signatures & Compose", "Calendar", "Notifications", "Privacy & Security", "Advanced"]
    );
    for p in Pane::ALL {
        assert!(schema::controls(p).count() > 0, "{p:?} has controls");
    }
}

// ---------------------------------------------------------------- SET-02, SET-04

#[test]
fn set_02_density_compact_persists_under_appearance_key() {
    let dir = tmp("set02");
    let (mut st, mut s) = SettingsStore::open(&dir);
    st.set(&mut s, "appearance.density", json!("compact"), NOW).unwrap();
    assert_eq!(s.density, Density::Compact, "the shell's field changed at once");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(file["appearance"]["density"], json!("compact"));
    // A change the shell makes itself (View › Density) is written on the next sync.
    s.density = Density::Roomy;
    assert!(st.sync(&mut s, NOW).wrote);
    let file: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(file["appearance"]["density"], json!("roomy"));
}

#[test]
fn set_04_outside_edit_applies_and_invalid_file_keeps_last_valid() {
    let dir = tmp("set04");
    let (mut st, mut s) = SettingsStore::open(&dir);
    st.save(&s).unwrap();
    let path = dir.join("settings.json");
    // Writing "theme": "dark" by hand flips the theme on the next poll.
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["appearance"]["theme"] = json!("dark");
    std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    assert!(st.sync(&mut s, NOW).reloaded);
    assert_eq!(s.theme, ThemeMode::Dark);
    // A trailing comma: line 12 is the brace after it.
    let bad = "{\n  \"appearance\": {\n    \"theme\": \"light\",\n    \"density\": \"compact\"\n  },\n  \"general\": {\n    \"open_at_login\": false\n  },\n  \"inbox\": {\n    \"undo_depth\": 60\n  },\n}\n";
    assert_eq!(bad.lines().nth(11), Some("}"));
    std::fs::write(&path, bad).unwrap();
    st.sync(&mut s, NOW);
    let banner = st.banner.clone().expect("banner shown");
    assert!(banner.starts_with("settings.json line 12: "), "{banner}");
    assert!(banner.contains("trailing comma"), "{banner}");
    assert_eq!(s.theme, ThemeMode::Dark, "the last valid settings stay");
    // The broken file is not overwritten while the banner shows.
    s.density = Density::Roomy;
    st.sync(&mut s, NOW);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
}

#[test]
fn set_04_unknown_keys_are_preserved() {
    let src = r#"{"appearance": {"theme": "dark", "future_knob": 3}, "future_section": {"x": 1}, "inbox": {"undo_depth": 70, "later": true}}"#;
    let s = Settings::parse(src).unwrap();
    let back: Value = serde_json::from_str(&s.to_json()).unwrap();
    assert_eq!(back["future_section"]["x"], json!(1));
    assert_eq!(back["appearance"]["future_knob"], json!(3));
    assert_eq!(back["inbox"]["later"], json!(true));
    assert_eq!(back["inbox"]["undo_depth"], json!(70));
}

// ---------------------------------------------------------------- SET-03

#[test]
fn set_03_first_launch_shows_every_default() {
    let dir = tmp("set03");
    let (_st, s) = SettingsStore::open(&dir);
    assert!(!dir.join("settings.json").exists());
    let shown = |key: &str| schema::control(key).unwrap().value_title(&s).unwrap_or_else(|| panic!("{key} has a title"));
    // 12's defaults tables, pane by pane.
    let expected = [
        ("general.badge", "Critical + Important unread"),
        ("general.sync_interval_secs", "Every 30 s"),
        ("general.body_cache_days", "90 days"),
        ("general.attachment_autodownload_mb", "10 MB"),
        ("general.attachment_cache_gb", "5 GB"),
        ("general.update_channel", "Stable"),
        ("inbox.done_action", "Archive (remove from Inbox)"),
        ("inbox.after_done", "Next older thread"),
        ("inbox.undo_toast_secs", "5 s"),
        ("inbox.mark_read", "When opened"),
        ("inbox.thread_order", "Oldest first"),
        ("inbox.classifier", "Rules + connected agents"),
        ("mcp.audit_retention_days", "90 days"),
        ("agent.endpoint", "Ollama"),
        ("keyboard.preset", "Fini"),
        ("appearance.theme", "System"),
        ("appearance.accent", "Fini Blue"),
        ("appearance.density", "Comfortable"),
        ("appearance.dark_html", "Adapt colours"),
        ("appearance.reader_width", "Readable (720 pt)"),
        ("compose.format", "Markdown"),
        ("compose.undo_send_secs", "10 s"),
        ("compose.default_reply", "Reply"),
        ("compose.large_file_mb", "25 MB"),
        ("notify.critical", "Banner + sound"),
        ("notify.important", "Banner"),
        ("notify.notifications", "None"),
        ("notify.marketing", "None"),
        ("notify.screener", "Badge only"),
        ("notify.preview", "Always"),
        ("privacy.remote_content", "Ask"),
        ("privacy.lock_after", "Never"),
        ("advanced.log_level", "Info"),
        ("advanced.sync_page_size", "500"),
        ("advanced.proxy", "Use system settings"),
    ];
    for (k, t) in expected {
        assert_eq!(shown(k), t, "{k}");
    }
    let b = |k: &str| s.get(k).unwrap().as_bool().unwrap();
    assert!(!b("mcp.enabled"), "MCP off");
    assert!(!b("mcp.http.enabled"));
    assert!(!b("agent.enabled"));
    assert!(!b("privacy.crash_reports"));
    assert!(!b("privacy.read_receipt_prompt"));
    assert!(b("privacy.block_trackers"));
    assert!(b("general.keep_running") && b("general.menu_bar_extra") && b("general.restore_windows"));
    assert!(!b("general.open_at_login"));
    assert_eq!(s.get("inbox.undo_depth"), Some(json!(50)));
    assert_eq!(s.get("inbox.bulk_confirm_threshold"), Some(json!(25)));
    assert_eq!(s.get("mcp.max_batch"), Some(json!(50)));
    assert_eq!(s.get("keyboard.chord_timeout_ms"), Some(json!(1500)));
    assert_eq!(s.get("appearance.font_size"), Some(json!(13.0)));
    assert_eq!(s.get("advanced.sync_concurrency"), Some(json!(4)));
    // Every choice control's default is one of its own options.
    for c in schema::CONTROLS.iter().filter(|c| matches!(c.kind, Kind::Popup(o) | Kind::Segmented(o) | Kind::Radio(o) if !o.is_empty())) {
        if let Some(k) = c.key {
            if k == "general.browser" || k == "inbox.launch_view" {
                continue;
            }
            assert!(c.value_title(&s).is_some(), "{k}'s default is not one of its options");
        }
    }
    assert!(c_title(&s, "inbox.launch_view") == "Inbox");
}

fn c_title(s: &Settings, k: &str) -> &'static str {
    schema::control(k).unwrap().value_title(s).unwrap()
}

// ---------------------------------------------------------------- SET-05, SET-06

#[test]
fn set_05_search_undo_finds_three_controls_in_two_panes() {
    let hits = schema::search("undo");
    let labels: Vec<(&str, Pane)> = hits.iter().map(|m| (m.control.label, m.control.pane)).collect();
    assert_eq!(labels, [("Undo history", Pane::InboxTriage), ("Undo toast stays for", Pane::InboxTriage), ("Undo send delay", Pane::SignaturesCompose)]);
    assert_eq!(schema::panes_matching("UNDO"), [Pane::InboxTriage, Pane::SignaturesCompose]);
    for m in &hits {
        assert_eq!(m.ranges, vec![0..4], "{} highlights 'Undo'", m.control.label);
    }
}

#[test]
fn set_06_restore_defaults_resets_only_that_pane() {
    let mut s = Settings::default();
    s.set("appearance.density", json!("compact")).unwrap();
    s.set("compose.undo_send_secs", json!(30)).unwrap();
    schema::restore_pane(&mut s, Pane::Appearance);
    assert_eq!(s.density, Density::Comfortable);
    assert_eq!(s.compose.undo_send_secs, 30, "Signatures & Compose untouched");
}

// ---------------------------------------------------------------- SET-07, SET-13 (Gmail send-as)

/// The recorded `users.settings.sendAs` response fini-gmail's mock serves,
/// mapped as fini-gmail's provider maps it.
fn gmail_send_as(signature_override: Option<&str>) -> Vec<SendAsAlias> {
    let v: Value = serde_json::from_str(include_str!("../../../fini-gmail/fixtures/send_as.json")).unwrap();
    v["sendAs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| SendAsAlias {
            email: a["sendAsEmail"].as_str().unwrap().into(),
            display_name: a["displayName"].as_str().map(str::to_string),
            reply_to: None,
            signature_html: match (signature_override, a["sendAsEmail"].as_str()) {
                (Some(sig), Some("alias@example.com")) => Some(sig.into()),
                _ => a["signature"].as_str().map(str::to_string),
            },
            is_primary: a["isPrimary"].as_bool().unwrap_or(false),
            is_default: a["isDefault"].as_bool().unwrap_or(false),
            verified: a["isPrimary"].as_bool().unwrap_or(false) || a["verificationStatus"] == "accepted",
        })
        .collect()
}

#[test]
fn set_07_send_as_orchid_and_imap_alias() {
    let mut s = Settings::default();
    s.add_account("g", ProviderKind::Gmail, "pat@example.com", "Pat", Ownership::Mine);
    s.add_account("i", ProviderKind::Imap, "pat@imap.example", "Pat IMAP", Ownership::Mine);
    // The Send-as table lists the two verified Gmail addresses, read-only.
    s.apply_send_as("g", &gmail_send_as(None));
    let listed: Vec<&str> = s.account("g").unwrap().send_as.iter().map(|a| a.address.as_str()).collect();
    assert_eq!(listed, ["pat@example.com", "alias@example.com"]);
    assert!(s.add_alias("g", "x@example.com", "").is_err(), "Gmail aliases come from Gmail");
    // Colour → Orchid: the marker token changes at once.
    let orchid = fini_app::theme::tokens::ACCOUNT_COLORS.iter().position(|c| c.name == "Mauve").unwrap() as u8 + 1;
    s.set_account_colour("g", orchid).unwrap();
    assert_eq!(s.account_colour_token("g"), Some(fini_provider::accounts::ACCOUNT_PALETTE[orchid as usize - 1]));
    // IMAP: an alias added by hand is selectable in From.
    s.add_alias("i", "billing@imap.example", "Billing").unwrap();
    assert!(s.account("i").unwrap().from_addresses().contains(&"billing@imap.example".to_string()));
    // Position, description, ownership, unified, sync, Screener, default From.
    s.move_account("i", 1).unwrap();
    assert_eq!(s.accounts[0].id, "i");
    s.account_mut("i").unwrap().default_from = Some("billing@imap.example".into());
    assert_eq!(s.account("i").unwrap().default_from(), "billing@imap.example");
    s.set_screener("g", false);
    assert!(!s.screener_on("g"));
}

#[test]
fn set_07_from_names_prefilled_typed_and_kept() {
    let mut s = Settings::default();
    s.add_account("g", ProviderKind::Gmail, "pat@example.com", "Deverge", Ownership::Mine);
    let name = |s: &Settings, a: &str| s.account("g").unwrap().from_name(a);
    assert_eq!(name(&s, "pat@example.com"), None, "never the account's own label");
    let list = |n: Option<&str>| {
        let mut l = gmail_send_as(None);
        l[0].display_name = n.map(str::to_string);
        l
    };
    s.apply_send_as("g", &list(Some("Pat Example")));
    assert_eq!(name(&s, "PAT@example.com").as_deref(), Some("Pat Example"));
    // A read that found no name keeps the last one.
    s.apply_send_as("g", &list(None));
    assert_eq!(name(&s, "pat@example.com").as_deref(), Some("Pat Example"));
    // Committing the field unchanged types nothing: the prefill keeps following the provider.
    s.set_from_name("g", "pat@example.com", "Pat Example").unwrap();
    assert!(s.account("g").unwrap().from_names.is_empty());
    // Typed wins over the provider, through the file and back; empty means no name.
    s.set_from_name("g", "pat@example.com", "  Pat D'Example ").unwrap();
    s.apply_send_as("g", &list(Some("Google Name")));
    let mut s = Settings::parse(&s.to_json()).unwrap();
    assert_eq!(name(&s, "pat@example.com").as_deref(), Some("Pat D'Example"));
    s.set_from_name("g", "pat@example.com", "").unwrap();
    assert_eq!(name(&s, "pat@example.com"), None);
    assert!(s.from_names().contains(&("pat@example.com".to_string(), None)));
}

#[test]
fn set_13_gmail_signature_seeds_once_verbatim_then_the_row_is_finis() {
    let mut s = Settings::default();
    s.add_account("g", ProviderKind::Gmail, "pat@example.com", "Pat", Ownership::Mine);
    let gmail = "<div dir=\"ltr\"><img src=\"https://lh3.googleusercontent.com/logo=s96\" width=\"96\" height=\"32\"><br><font face=\"georgia, serif\" color=\"#1155cc\"><b>Pat</b></font> \u{2014} <i>alias</i> desk<script>x()</script></div>";
    s.apply_send_as("g", &gmail_send_as(Some(gmail)));
    let rows: Vec<(&str, &str)> = s.compose.signatures.iter().map(|r| (r.account.as_str(), r.address.as_str())).collect();
    assert_eq!(rows, [("g", "pat@example.com"), ("g", "alias@example.com")], "one row per send-as address");
    // Gmail's HTML as Gmail held it (D175), sanitised: the logo URL, the font and colour stay.
    let seeded = s.signature_for("alias@example.com").unwrap();
    assert!(seeded.contains("src=\"https://lh3.googleusercontent.com/logo=s96\"") && seeded.contains("width=\"96\""), "{seeded}");
    assert!(seeded.contains("face=\"georgia, serif\"") && seeded.contains("color=\"#1155cc\"") && seeded.contains("<b>Pat</b>") && seeded.contains("<i>alias</i>"), "{seeded}");
    assert!(!seeded.contains("script") && !seeded.contains("x()"), "{seeded}");
    // Edited in Settings, then a later sync carries a changed Gmail signature.
    s.set_signature("g", "alias@example.com", "<b>Desk</b> · <a href=\"https://example.com\" onclick=\"x()\">site</a>").unwrap();
    s.apply_send_as("g", &gmail_send_as(Some("<div>New desk</div>")));
    let mine = "<b>Desk</b> · <a href=\"https://example.com\">site</a>";
    assert_eq!(s.signature_for("alias@example.com").as_deref(), Some(mine), "the row stays as edited, sanitised");
    // Saved with the other settings, as HTML, not with the provider's copy.
    let json: Value = serde_json::from_str(&s.to_json()).unwrap();
    assert_eq!(json["compose"]["signatures"][1], serde_json::json!({"account": "g", "address": "alias@example.com", "html": mine}));
    // A signature with no text and no image is stored empty (adds nothing).
    s.set_signature("g", "pat@example.com", "<div><br></div>").unwrap();
    assert_eq!(s.signature_for("pat@example.com"), None);
    // The table lists every From address of every account, empty ones too.
    s.add_account("i", ProviderKind::Imap, "pat@imap.example", "IMAP", Ownership::Mine);
    let table: Vec<(String, String)> = s.signature_table().into_iter().map(|(a, _, addr, _)| (a, addr)).collect();
    assert_eq!(table, [("g".into(), "pat@example.com".into()), ("g".into(), "alias@example.com".into()), ("i".into(), "pat@imap.example".into())]);
    assert!(s.set_signature("g", "stranger@example.com", "x").is_err(), "only the account's own From addresses");
}

#[test]
fn set_13_rows_saved_by_0_1_17_and_d174_migrate_to_html_once() {
    let old = r#"{"compose":{"signatures":[
        {"address":"a@example.com","source":"gmail","fini":"","gmail":"<div><img src=\"https://a.example/logo.png\" width=\"80\"><b>A</b><br><a href=\"https://a.example\">site</a></div>"},
        {"address":"b@example.com","source":"fini","fini":"**B** by hand","gmail":"<div>ignored</div>"},
        {"address":"c@example.com","source":"none","fini":"x","gmail":"<div>y</div>"},
        {"account":"d","address":"d@example.com","text":"**D** · *desk*\n[site](https://d.example)"},
        {"account":"e","address":"e@example.com","html":"<b>E</b>"}]}}"#;
    let s = Settings::parse(old).unwrap();
    // 0.1.17's Gmail signature: kept as HTML, logo included (D174 had turned it into Markdown).
    let a = s.signature_for("a@example.com").unwrap();
    assert!(a.contains("src=\"https://a.example/logo.png\"") && a.contains("<b>A</b>") && a.contains("href=\"https://a.example\""), "{a}");
    // Markdown (0.1.17's Fini signature, D174's rows) becomes HTML.
    assert_eq!(s.signature_for("b@example.com").as_deref(), Some("<div><strong>B</strong> by hand</div>"));
    assert_eq!(s.signature_for("c@example.com"), None);
    let d = s.signature_for("d@example.com").unwrap();
    assert!(d.contains("<strong>D</strong>") && d.contains("<em>desk</em>") && d.contains("<a href=\"https://d.example\">site</a>") && d.contains("<br>"), "{d}");
    assert_eq!(s.signature_for("e@example.com").as_deref(), Some("<b>E</b>"));
    // Written back without the old fields, and reading it again changes nothing.
    let json = s.to_json();
    assert!(!json.contains("\"source\"") && !json.contains("\"gmail\"") && !json.contains("\"text\""), "{json}");
    assert_eq!(Settings::parse(&json).unwrap().compose.signatures, s.compose.signatures);
}

#[test]
fn set_13_cmp_16_stored_signature_keeps_images_as_files_not_data() {
    use fini_app::compose::sig_images::{refs, SigImages};
    let png: &[u8] = include_bytes!("../fixtures/signature-logo.png");
    let dir = tmp("set13-images");
    let store = SigImages::new(dir.join("signature-images"));
    use base64::Engine;
    let pasted = format!("<p><b>Pat</b></p><img src=\"data:image/png;base64,{}\" onerror=\"x()\" width=\"120\">", base64::engine::general_purpose::STANDARD.encode(png));
    let html = store.store_html(&pasted);
    assert!(!html.contains("data:") && !html.contains("onerror"), "{html}");
    let names = refs(&html);
    assert_eq!(names.len(), 1);
    assert!(dir.join("signature-images").join(&names[0]).exists(), "kept under the settings directory");
    assert_eq!(store.get(&names[0]).unwrap().bytes, png);
    // The same image twice is one file.
    assert_eq!(refs(&store.store_html(&pasted)), names);
}

// ---------------------------------------------------------------- SET-09

#[test]
fn set_09_done_action_changes_the_label_operation() {
    let s = Settings::default();
    let m = msg("a", "m1", "x@example.com", "hi", &[Label::Inbox, Label::Unread], NOW);
    let plan = s.done_plan(std::slice::from_ref(&m));
    assert_eq!(plan.len(), 1);
    assert!(plan[0].remove.contains(&Label::Inbox), "default E removes INBOX");
    assert!(plan[0].add.is_empty());
    let mut s = s;
    s.set("inbox.done_action", json!("label")).unwrap();
    let plan = s.done_plan(std::slice::from_ref(&m));
    assert_eq!(plan[0].add.iter().map(Label::name).collect::<Vec<_>>(), ["Fini/Done"]);
    assert!(!plan[0].remove.contains(&Label::Inbox));
    let mut labels = m.labels.clone();
    plan[0].apply(&mut labels);
    assert!(labels.contains(&Label::Inbox), "INBOX stays present");
}

// ---------------------------------------------------------------- SET-12

#[test]
fn set_12_recording_cmd_space_for_star_names_spotlight_and_saves_one_override() {
    let dir = tmp("set12");
    let path = dir.join("keymap.json");
    let km = Keymap::defaults(Platform::Mac, Preset::Fini);
    let r = keys::record(&path, &km, "fini.star", "cmd-space").unwrap();
    let markers: Vec<String> = r.conflicts.iter().map(|c| c.marker()).collect();
    assert!(markers.iter().any(|m| m.contains("Spotlight")), "{markers:?}");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let groups = file.as_array().unwrap();
    let n: usize = groups.iter().map(|g| g["bindings"].as_object().unwrap().len()).sum();
    assert_eq!(n, 1, "only the changed binding: {file}");
    assert_eq!(groups[0]["bindings"]["cmd-space"], json!("fini.star"));
    // The file loads back through the shell's keymap reader.
    let (km2, _) = fini_app::keymap::user::build(Platform::Mac, Preset::Fini, Some(&std::fs::read_to_string(&path).unwrap())).unwrap();
    assert!(km2.bindings_for("fini.star").iter().any(|b| b.keys.norm() == "cmd-space"));
    // A duplicate in the same context is flagged too.
    let dup = keys::conflicts(&km, "fini.star", "e").unwrap();
    assert!(dup.iter().any(|c| matches!(c, keys::Conflict::Duplicate { .. })), "{dup:?}");
}

// ---------------------------------------------------------------- SET-14

#[test]
fn set_14_undo_send_default_10s_and_message_waits() {
    let s = Settings::default();
    assert_eq!(UNDO_SEND_CHOICES, [0, 5, 10, 20, 30]);
    let titles: Vec<&str> = schema::control("compose.undo_send_secs").unwrap().options().into_iter().map(|(_, t)| t).collect();
    assert_eq!(titles, ["Off", "5 s", "10 s", "20 s", "30 s"]);
    assert_eq!(s.undo_send_ms(), 10_000);
    let mut q = fini_app::settings::apply::UndoSendQueue::default();
    let mut sent: Vec<&str> = vec![];
    let id = q.push("reply", NOW);
    sent.extend(q.due(&s, NOW + 9_999));
    assert!(sent.is_empty() && q.toast_visible(id), "toast showing, nothing sent before 10 s");
    sent.extend(q.due(&s, NOW + 10_000));
    assert_eq!(sent, ["reply"]);
    assert!(!q.toast_visible(id));
    // Undo inside the window: never sent.
    let id = q.push("oops", NOW);
    assert_eq!(q.undo(id), Some("oops"));
    assert!(q.due(&s, NOW + 60_000).is_empty());
}

// ---------------------------------------------------------------- SET-15

#[test]
fn set_15_one_row_per_class_and_quiet_hours() {
    let rows: Vec<&str> = schema::controls(Pane::Notifications).filter(|c| matches!(c.kind, Kind::Popup(_)) && c.key.is_some_and(|k| ["notify.critical", "notify.important", "notify.notifications", "notify.marketing"].contains(&k))).map(|c| c.label).collect();
    assert_eq!(rows, ["Critical", "Important", "Notifications", "Marketing"]);
    assert!(schema::controls(Pane::Notifications).all(|c| c.label != "Other mail" && c.label != "Feed"));
    let mut s = two_accounts();
    let noon = 12 * 60;
    assert_eq!(s.notification("a", MailClass::Important, false, false, noon), Some(false), "banner, no sound");
    assert_eq!(s.notification("a", MailClass::Marketing, false, false, noon), None);
    s.set("notify.quiet_hours.enabled", json!(true)).unwrap();
    let late = 23 * 60;
    assert_eq!(s.notification("a", MailClass::Critical, false, false, late), Some(true), "Critical banner with sound in quiet hours");
    assert_eq!(s.notification("a", MailClass::Notification, false, false, late), None);
    assert_eq!(s.notification("a", MailClass::Important, false, false, late), None);
    // The policy the triage engine runs is the same one.
    let p = s.triage_settings().notify;
    assert_eq!(p.decide(&AccountId::new("a"), MailClass::Critical, false, false, false), Some(true));
}

/// Every choice offered is one the app acts on, not the default by accident.
#[test]
fn set_09_set_21_every_choice_offered_is_acted_on() {
    use fini_render::readstate::MarkRead;
    use fini_triage::BadgeSource;
    let mut s = Settings::default();
    let mut read = vec![];
    for (v, _) in schema::control("inbox.mark_read").unwrap().options() {
        s.set("inbox.mark_read", v).unwrap();
        read.push(s.mark_read());
    }
    assert_eq!(read, [MarkRead::WhenOpened, MarkRead::After2s, MarkRead::Manually]);
    let mut badge = vec![];
    for (v, _) in schema::control("general.badge").unwrap().options() {
        s.set("general.badge", v).unwrap();
        badge.push(s.triage_settings().badge);
    }
    assert_eq!(badge, [BadgeSource::CriticalOnly, BadgeSource::CriticalAndImportant, BadgeSource::AllInbox, BadgeSource::None]);
}

// ---------------------------------------------------------------- SET-16

#[test]
fn set_16_tracking_pixel_not_fetched_on_fresh_install() {
    use fini_render::remote::{decide, Decision, TrackerList};
    use fini_render::resources::{RemoteResource, ResourceKind};
    let s = Settings::default();
    let pixel = RemoteResource { id: 0, url: "https://img.news.example/open.gif".into(), kind: ResourceKind::Image, hidden: false, declared_width: Some(1.0), declared_height: Some(1.0) };
    let hero = RemoteResource { id: 1, url: "https://img.news.example/hero.png".into(), kind: ResourceKind::Image, hidden: false, declared_width: None, declared_height: None };
    let allowed = s.remote_allowed("a", "news@news.example", false);
    assert!(!allowed);
    assert!(s.blocks_trackers());
    let d = decide(&[pixel, hero], allowed, &TrackerList::bundled());
    assert!(d.iter().all(|x| *x != Decision::Fetch), "no request to the image host: {d:?}");
    // Trackers stay blocked while remote content is blocked, even if switched off by hand.
    let mut s = s;
    s.set("privacy.block_trackers", json!(false)).unwrap();
    assert!(s.privacy.block_trackers);
}

// ---------------------------------------------------------------- SET-17

#[test]
fn set_17_crash_reports_off_and_scrubbed() {
    let mut s = Settings::default();
    let raw = "panic in reader: thread 'main' at src/reader.rs:10 while showing \"Invoice 4411 overdue\" from jane.doe@client.example to sam@deverge.example";
    let subjects = vec!["Invoice 4411 overdue".to_string()];
    assert_eq!(s.crash_report(raw, &subjects), None, "off by default: nothing is sent");
    assert!(schema::controls(Pane::PrivacySecurity).any(|c| c.label == "Usage analytics"));
    s.set("privacy.crash_reports", json!(true)).unwrap();
    let r = s.crash_report(raw, &subjects).unwrap();
    assert!(!r.contains('@'), "{r}");
    assert!(!r.contains("Invoice 4411 overdue"), "{r}");
    assert!(r.contains("src/reader.rs"), "the useful part stays: {r}");
}

// ---------------------------------------------------------------- SET-18

#[test]
fn set_18_debug_reverts_to_info_after_24h() {
    let dir = tmp("set18");
    let (mut st, mut s) = SettingsStore::open(&dir);
    st.set(&mut s, "advanced.log_level", json!("debug"), NOW).unwrap();
    assert_eq!(c_title(&s, "advanced.log_level"), "Debug");
    st.sync(&mut s, NOW + DAY - 1);
    assert_eq!(s.advanced.log_level, "debug");
    assert!(st.sync(&mut s, NOW + DAY).wrote);
    assert_eq!(c_title(&s, "advanced.log_level"), "Info", "the pane shows Info");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(file["advanced"]["log_level"], json!("info"));
    for l in ["Data folder", "Settings file", "Log level", "Concurrent sync requests per account", "Sync page size", "Provider limits", "HTML rendering engine"] {
        assert!(schema::controls(Pane::Advanced).any(|c| c.label == l), "{l}");
    }
}

// ---------------------------------------------------------------- SET-19

fn item(account: &str, id: &str, from: &str, subject: &str) -> MailItem {
    MailItem::new(msg(account, id, from, subject, &[Label::Inbox, Label::Unread], NOW))
}

#[test]
fn set_19_screener_follows_ownership_and_machine_mail_bypasses() {
    let mut s = Settings::default();
    s.add_account("mine", ProviderKind::Gmail, "sam@personal.example", "Pat", Ownership::Mine);
    s.add_account("acme", ProviderKind::Gmail, "pat@acme.example", "Acme", Ownership::Client);
    s.add_account("dev", ProviderKind::Gmail, "sam@deverge.example", "Deverge", Ownership::Administered);
    assert!(s.screener_on("mine") && !s.screener_on("acme") && !s.screener_on("dev"), "D35");
    let mut t = fini_triage::Triage::new(Pipeline::shipped(), s.keyword_list(), s.triage_settings());
    for id in ["mine", "acme", "dev"] {
        let a = s.account(id).unwrap();
        t.add_account(fini_triage::AccountInfo::new(s.core_account(id).unwrap(), &a.label, s.account_colour_token(id).unwrap()));
    }
    let to_client = t.ingest(item("acme", "c1", "stranger@new.example", "hello"), NOW);
    assert!(!to_client.screened && !to_client.delta.add.contains(&Label::Screener));
    assert!(matches!(to_client.class, MailClass::Important | MailClass::Notification | MailClass::Marketing));
    let to_mine = t.ingest(item("mine", "m1", "stranger@new.example", "hello"), NOW);
    assert!(to_mine.screened, "same message to Mine waits in the Screener");
    let mut gh = item("mine", "g1", "notifications@github.com", "[acme/api] Review requested #812")
        .with_header("X-GitHub-Reason", "review_requested")
        .with_header("List-Id", "acme/api <api.acme.github.com>");
    gh.auth = AuthResults::dkim_pass("github.com");
    let o = t.ingest(gh, NOW);
    assert!(!o.screened);
    assert_eq!(o.class, MailClass::Important);
    // Changing the account's row in Inbox & Triage › Screener changes it.
    s.set_screener("acme", true);
    assert!(s.core_account("acme").unwrap().screener_on);
}

// ---------------------------------------------------------------- SET-21

#[test]
fn set_21_interval_ignores_visibility_and_prompt_once_after_first_account() {
    let mut s = Settings::default();
    assert_eq!(s.general.poll_interval_ms(), Some(30_000), "the interval is the setting itself, shown or hidden");
    assert!(s.general.poll_interval_ms().unwrap() <= 60_000);
    s.set("general.sync_interval_secs", json!(300)).unwrap();
    assert!(s.general.poll_help().is_some());
    let fake = fini_platform::fake::FakePlatform::default();
    assert!(!s.account_connected(&fake), "no prompt with no accounts");
    assert_eq!(fake.state.lock().unwrap().authorization_requests, 0);
    s.add_account("a", ProviderKind::Gmail, "sam@personal.example", "Pat", Ownership::Mine);
    assert!(s.account_connected(&fake));
    s.add_account("b", ProviderKind::Gmail, "sam@deverge.example", "Pat", Ownership::Administered);
    assert!(!s.account_connected(&fake), "never again");
    assert_eq!(fake.state.lock().unwrap().authorization_requests, 1);
    // It survives a relaunch.
    let back = Settings::parse(&s.to_json()).unwrap();
    assert!(back.notify.permission_requested);
}

// ---------------------------------------------------------------- SET-22

#[test]
fn set_22_exception_rows_remove_and_read_receipts() {
    use fini_render::remote::RemoteChoice;
    let mut s = two_accounts();
    assert!(!s.remote_allowed("a", "news@shop.example", false));
    s.add_remote_exception(RemoteChoice::AlwaysFromDomain, "News@Shop.example", "a", "2026-12-11");
    let row = &s.privacy.remote_content_exceptions[0];
    assert_eq!((row.kind.as_str(), row.value.as_str(), row.account.as_str()), ("domain", "shop.example", "a"));
    assert!(s.remote_allowed("a", "other@shop.example", false));
    assert!(!s.remote_allowed("b", "other@shop.example", false), "the row is for its account");
    s.remove_remote_exception(0);
    assert!(!s.remote_allowed("a", "news@shop.example", false), "blocked again on the next open");
    // Per-account "Also load for people I have written to", off by default.
    assert!(!s.account("a").unwrap().remote_content_sent_to);
    assert!(!s.remote_allowed("a", "friend@x.example", true));
    s.account_mut("a").unwrap().remote_content_sent_to = true;
    assert!(s.remote_allowed("a", "friend@x.example", true));
    // Read receipts: no prompt under the defaults.
    assert!(!s.read_receipt_prompt(true));
}

// ---------------------------------------------------------------- SET-23, SET-24

#[test]
fn set_23_menu_bar_extra_follows_keep_running_and_cache_is_5gb() {
    let mut s = Settings::default();
    assert!(s.general.menu_bar_extra_shown());
    assert_eq!(c_title(&s, "general.attachment_cache_gb"), "5 GB");
    assert_eq!(s.general.attachment_cache_bytes(), Some(5 * 1024 * 1024 * 1024));
    s.set("general.keep_running", json!(false)).unwrap();
    assert!(!s.general.menu_bar_extra_shown(), "status item removed");
    assert!(!s.general.menu_bar_extra_enabled(), "its toggle disabled");
}

#[test]
fn set_24_undo_history_bounds_and_five_second_toast() {
    let dir = tmp("set24");
    let (mut st, mut s) = SettingsStore::open(&dir);
    st.set(&mut s, "inbox.undo_depth", json!(10), NOW).unwrap();
    assert_eq!(s.inbox.undo_depth, 50);
    st.set(&mut s, "inbox.undo_depth", json!(9999), NOW).unwrap();
    assert_eq!(s.inbox.undo_depth, 500);
    assert_eq!(schema::control("inbox.undo_depth").unwrap().kind, Kind::Stepper { min: 50, max: 500, step: 10 });
    let s = Settings::default();
    let mut t = fini_triage::Triage::new(Pipeline::shipped(), s.keyword_list(), s.triage_settings());
    let mut d = Settings::default();
    d.add_account("a", ProviderKind::Gmail, "sam@personal.example", "Pat", Ownership::Mine);
    t.add_account(fini_triage::AccountInfo::new(d.core_account("a").unwrap(), "ME", "account.1"));
    let o = t.ingest(item("a", "x1", "boss@work.example", "status"), NOW);
    let toast = t.act(fini_core::TriageAction::Done, &[o.key], NOW);
    assert_eq!(toast.visible_ms, 5_000, "Done's toast stays 5 s");
}

// ---------------------------------------------------------------- PRV-26, PRV-27

#[test]
fn prv_26_third_account_gets_colour_3_and_change_survives_relaunch() {
    let dir = tmp("prv26");
    let (mut st, mut s) = SettingsStore::open(&dir);
    s.add_account("a", ProviderKind::Gmail, "a@gmail.com", "A", Ownership::Mine);
    s.add_account("b", ProviderKind::Gmail, "b@b.example", "B", Ownership::Mine);
    let c = s.add_account("c", ProviderKind::Gmail, "c@c.example", "C", Ownership::Mine).color;
    assert_eq!(c, 3);
    s.set_account_colour("c", 6).unwrap();
    assert_eq!(s.account_colour_token("c"), Some("account.6"), "row marker and sidebar dot read this token");
    st.save(&s).unwrap();
    let (_st2, back) = SettingsStore::open(&dir);
    assert_eq!(back.account("c").unwrap().color, 6);
    assert_eq!(back.registry().get(&AccountId::new("c")).unwrap().colour.number(), 6);
}

#[test]
fn prv_27_dragging_b_above_a_makes_b_cmd1_and_default_from() {
    let mut s = Settings::default();
    s.add_account("a", ProviderKind::Gmail, "a@gmail.com", "A", Ownership::Mine);
    s.add_account("b", ProviderKind::Gmail, "b@b.example", "B", Ownership::Mine);
    assert_eq!(s.shortcut_account(1).as_deref(), Some("a"));
    s.move_account("b", 1).unwrap();
    assert_eq!(s.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!(s.shortcut_account(1).as_deref(), Some("b"), "⌘1 filters to B");
    assert_eq!(s.new_message_from().as_deref(), Some("b@b.example"), "new compose defaults to B");
    assert_eq!(s.registry().default_from_address(), Some("b@b.example"));
}

// ---------------------------------------------------------------- AGT-25

fn vercel(id: &str, days_ago: i64, class: MailClass) -> MailItem {
    MailItem::new(msg("a", id, "notifications@vercel.com", &format!("Deployment {id}"), &[Label::Inbox, Label::Class(class)], NOW - days_ago * DAY))
        .with_header("List-Id", "deployments <deploys.vercel.com>")
}

#[test]
fn agt_25_preview_lists_matching_cached_mail_and_changes_nothing() {
    let s = two_accounts();
    let cached = vec![
        vercel("v1", 1, MailClass::Important),
        vercel("v2", 3, MailClass::Notification),
        vercel("old", 40, MailClass::Important),
        MailItem::new(msg("a", "n1", "jane@client.example", "Lunch", &[Label::Inbox, Label::Class(MailClass::Important)], NOW - DAY)),
    ];
    let before: Vec<_> = cached.iter().map(|i| i.message.labels.clone()).collect();
    let draft = RuleDraft { field: Field::Header, header: "List-Id".into(), value: "vercel".into(), class: MailClass::Notification };
    let p = rules::preview(&s, &Pipeline::shipped(), &draft, &cached, NOW).unwrap();
    let rows: Vec<(&str, &str, &str)> = p.rows.iter().map(|r| (r.subject.as_str(), r.current.as_str(), r.new.as_str())).collect();
    assert_eq!(rows, [("Deployment v1", "Important", "Notifications"), ("Deployment v2", "Notifications", "Notifications")]);
    assert!(p.rows[0].changes && !p.rows[1].changes);
    assert!(p.summary.starts_with("2 of 3 messages"), "{}", p.summary);
    let after: Vec<_> = cached.iter().map(|i| i.message.labels.clone()).collect();
    assert_eq!(before, after, "saving nothing leaves every label unchanged");
}

/// The account's name (Description) is the full label the design's sidebar
/// shows ("Personal", "Deverge", "Client"; D158), and the only name it has (D215).
#[test]
fn set_07_account_name_defaults_and_shows_in_the_sidebar() {
    use fini_app::settings::accounts::{account_name, default_name};
    assert_eq!(default_name("pat@gmail.com"), "Personal");
    assert_eq!(default_name("sam.sample@harbour-sample.com.au"), "Harbour-sample");
    assert_eq!(default_name("pat@acme.example"), "Acme");
    // What onboarding stored before D158 (the address, or nothing) is not a name.
    assert_eq!(account_name("sam.sample@harbour-sample.com.au", "sam.sample@harbour-sample.com.au"), "Harbour-sample");
    assert_eq!(account_name("  ", "pat@gmail.com"), "Personal");
    assert_eq!(account_name("Client", "pat@acme.example"), "Client");
    // A Description that is only the sender's own name is not an account name.
    let mut s = Settings::default();
    s.add_account("g", ProviderKind::Gmail, "pat@gmail.com", "Patrick D'Orival", Ownership::Mine);
    s.account_mut("g").unwrap().send_as = vec![fini_app::settings::model::Alias { address: "pat@gmail.com".into(), name: "Patrick D'Orival".into() }];
    assert_eq!(s.account("g").unwrap().shown_name(), "Personal");
    assert_eq!(s.core_account("g").unwrap().display_name, "Personal", "triage and the window get the name");
    s.account_mut("g").unwrap().name = "Home".into();
    assert_eq!(s.core_account("g").unwrap().display_name, "Home", "a name typed in Settings wins");
}

// ───────────────────────── REQ-SET-26 (D167) ─────────────────────────

#[test]
fn set_26_remote_content_ask_always_never_persists() {
    use fini_render::remote::RemoteMode;
    let c = schema::control("privacy.remote_content").expect("the control exists");
    assert_eq!(c.options(), vec![(json!("ask"), "Ask"), (json!("always"), "Always"), (json!("never"), "Never")], "three choices, in this order");
    let s = Settings::default();
    assert_eq!(s.get("privacy.remote_content"), Some(json!("ask")), "Ask is the default");
    assert_eq!(s.remote_mode(), RemoteMode::Ask);

    // Choosing Always writes it to settings.json, and a fresh load reads it back.
    let dir = tmp("set26");
    let mut s = Settings::default();
    s.set("privacy.remote_content", json!("always")).unwrap();
    s.save(&dir).unwrap();
    let text = std::fs::read_to_string(Settings::path_in(&dir)).unwrap();
    assert!(text.contains("\"remote_content\": \"always\""), "{text}");
    let back = Settings::load(&dir);
    assert_eq!(back.get("privacy.remote_content"), Some(json!("always")));
    assert_eq!(back.remote_mode(), RemoteMode::Always);
    let mut never = back.clone();
    never.set("privacy.remote_content", json!("never")).unwrap();
    assert_eq!(never.remote_mode(), RemoteMode::Never);

    // Trackers stay blocked in every mode: the toggle cannot be turned off.
    for mode in ["ask", "always", "never"] {
        let mut t = Settings::default();
        t.set("privacy.remote_content", json!(mode)).unwrap();
        t.set("privacy.block_trackers", json!(false)).unwrap();
        assert_eq!(t.get("privacy.block_trackers"), Some(json!(true)), "trackers stay blocked under {mode}");
    }

    // 0.1.14's stored values read as the new ones.
    for (old, new) in [("block", "ask"), ("load", "always")] {
        let mut tree = Settings::default().to_value();
        tree["privacy"]["remote_content"] = json!(old);
        let d = tmp(&format!("set26-{old}"));
        std::fs::write(Settings::path_in(&d), serde_json::to_string(&tree).unwrap()).unwrap();
        assert_eq!(Settings::load(&d).get("privacy.remote_content"), Some(json!(new)), "{old} reads as {new}");
    }
}

// ---------------------------------------------------------------- every control is read or greyed

/// Where Fini reads each setting it offers: a file under `src/` and the text
/// that reads it there. The Settings window and the model do not count.
const READ_BY: &[(&str, &str, &str)] = &[
    ("general.badge", "integration/runtime.rs", "s.triage_settings()"),
    ("calendar.show_in_sidebar", "calendar/live.rs", "s.calendar.show_in_sidebar"),
    ("calendar.week_start", "calendar/live.rs", "s.calendar.week_start"),
    ("calendar.show_declined", "integration/runtime.rs", "settings.calendar.show_declined"),
    ("general.sync_interval_secs", "integration/runtime.rs", "s.general.poll_interval_ms()"),
    ("general.downloads_dir", "views/reader/mod.rs", "settings.general.downloads_dir"),
    ("general.auto_update", "update.rs", "settings.general.auto_update"),
    ("inbox.done_action", "inbox/mod.rs", "settings.done_action()"),
    ("inbox.undo_toast_secs", "views/main/toast.rs", "settings.inbox.undo_toast_secs"),
    ("inbox.mark_read", "integration/runtime.rs", "s.mark_read()"),
    ("keyboard.preset", "app.rs", "settings.keyboard_preset"),
    ("view.footer", "views/main/model.rs", "settings.footer"),
    ("appearance.theme", "views/main/model.rs", "settings.theme.resolve("),
    ("appearance.accent", "views/main/model.rs", "settings.accent.resolve("),
    ("appearance.density", "views/main/model.rs", "self.settings.density"),
    ("appearance.font_size", "views/main/model.rs", "self.settings.font_size"),
    ("compose.undo_send_secs", "integration/runtime.rs", "s.compose.undo_send_secs"),
    ("notify.critical", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.important", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.notifications", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.marketing", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.possibly_critical_screener", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.preview", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.quiet_hours.enabled", "integration/runtime.rs", "s.triage_settings()"),
    ("notify.sound", "integration/runtime.rs", "s.triage_settings()"),
    ("calendar.notify.new_invite", "calendar.rs", "s.calendar.notify.new_invite"),
    ("calendar.notify.changed_invite", "calendar.rs", "s.calendar.notify.changed_invite"),
    ("calendar.reminders.enabled", "calendar.rs", "s.calendar.reminders.enabled"),
    ("calendar.reminders.lead_minutes", "calendar.rs", "r.lead_minutes"),
    ("calendar.reminders.at_start", "calendar.rs", "r.at_start"),
    ("calendar.reminders.scope", "calendar.rs", "r.scope"),
    ("calendar.reminders.sound", "calendar.rs", "s.calendar.reminders.sound"),
    ("privacy.remote_content", "reader/mod.rs", "s.remote_mode()"),
];

/// Not greyed, and nothing reads them: each says why.
const NOT_READ: &[(&str, &str)] = &[
    ("privacy.block_trackers", "fixed: trackers are blocked in every mode (D167), and its switch does not move"),
];

/// Live rows without a key: the pane edits them, or they only tell something.
const LIVE_ROWS: &[&str] = &[
    "Default mail app", "Description", "Colour", "Ownership", "Send-as addresses", "Name", "Screen first-time senders", "OAuth client", "Status",
    "Re-authenticate…", "Full Resync…", "Revoke Access and Remove…", "Screener", "Possibly-critical keywords", "Shortcuts", "Conflicts", "Restore Preset Shortcuts",
    "Signatures", "Allow notifications", "Per-account", "Remote content exceptions", "Encrypt local mail cache", "Usage analytics", "Data folder", "Settings file",
    "Time zone", "Accounts", "Calendar permission",
];

fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push((p.to_string_lossy().replace('\\', "/"), std::fs::read_to_string(&p).unwrap()));
        }
    }
}

/// A setting Fini offers is acted on, or greyed. A new control fails here
/// until it is one or the other, and so does a greyed one that code reads.
#[test]
fn set_03_every_control_is_read_or_greyed() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    sources(&src, &mut files);
    files.retain(|(p, _)| !p.contains("/src/settings/") && !p.contains("/views/settings/"));
    assert!(files.len() > 40, "sources found: {}", files.len());
    let mut wrong = vec![];
    for c in schema::CONTROLS {
        let Some(key) = c.key else {
            if c.not_yet == LIVE_ROWS.contains(&c.label) {
                wrong.push(format!("{}: grey it, or name it in LIVE_ROWS once it does something", c.label));
            }
            continue;
        };
        let read = READ_BY.iter().find(|r| r.0 == key);
        let excused = NOT_READ.iter().any(|r| r.0 == key);
        match (c.not_yet, read) {
            (false, None) if !excused => wrong.push(format!("{key}: nothing reads it, and it is not greyed")),
            (_, Some(_)) if excused => wrong.push(format!("{key}: read, so it needs no excuse")),
            (true, Some(_)) => wrong.push(format!("{key}: read, but still greyed")),
            (false, Some((_, file, text))) if !files.iter().any(|(p, s)| p.ends_with(&format!("/src/{file}")) && s.contains(text)) => {
                wrong.push(format!("{key}: {file} no longer has \"{text}\""));
            }
            _ => {}
        }
        // `general.browser` read as `settings.general.browser` or `s.general.browser`.
        if c.not_yet {
            for (p, _) in files.iter().filter(|(_, s)| ["settings", "s"].iter().any(|v| s.contains(&format!("{v}.{key}")))) {
                wrong.push(format!("{key}: greyed, but {p} reads it"));
            }
        }
    }
    for k in READ_BY.iter().map(|r| r.0).chain(NOT_READ.iter().map(|r| r.0)) {
        assert!(schema::control(k).is_some(), "{k} is not a control");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- signatures go with their account (D203) -------------------------------

/// Two accounts, `a` and `b`, that both send from `team@example.com`.
fn two_with_a_shared_alias() -> Settings {
    use fini_provider::model::SendAsAlias;
    let from = |email: &str, sig: &str| SendAsAlias { email: email.into(), display_name: None, reply_to: None, signature_html: Some(sig.into()), is_primary: false, is_default: false, verified: true };
    let mut s = Settings::default();
    s.add_account("a", ProviderKind::Gmail, "a@example.com", "A", Ownership::Mine);
    s.add_account("b", ProviderKind::Gmail, "b@example.com", "B", Ownership::Mine);
    s.apply_send_as("a", &[from("a@example.com", "Ann"), from("a2@example.com", "Ann two"), from("empty@example.com", ""), from("team@example.com", "The team")]);
    s.apply_send_as("b", &[from("b@example.com", "Bob"), from("Team@example.com", "Not taken: it has one")]);
    s
}

fn rows(s: &Settings) -> Vec<(&str, &str, &str)> {
    s.compose.signatures.iter().map(|r| (r.account.as_str(), r.address.as_str(), r.html.as_str())).collect()
}

#[test]
fn sec_29_signatures_go_with_the_account_but_not_one_another_account_sends_from() {
    // The one that wrote the shared row first is removed, then the other.
    let mut s = two_with_a_shared_alias();
    s.remove_account("a").unwrap();
    assert_eq!(rows(&s), [("b", "team@example.com", "The team"), ("b", "b@example.com", "Bob")]);
    s.remove_account("b").unwrap();
    assert_eq!(rows(&s), []);
    // The other way round.
    let mut s = two_with_a_shared_alias();
    s.remove_account("b").unwrap();
    assert_eq!(rows(&s), [("a", "a@example.com", "Ann"), ("a", "a2@example.com", "Ann two"), ("a", "empty@example.com", ""), ("a", "team@example.com", "The team")]);
    // A row last edited for an account that no longer sends from the address,
    // and one of an address its account no longer has.
    let mut s = two_with_a_shared_alias();
    s.compose.signatures.iter_mut().find(|r| r.address == "a2@example.com").unwrap().account = "b".into();
    s.account_mut("a").unwrap().send_as.retain(|x| x.address != "empty@example.com");
    s.remove_account("a").unwrap();
    assert_eq!(rows(&s), [("b", "team@example.com", "The team"), ("b", "b@example.com", "Bob")]);
}

#[test]
fn sec_29_the_question_counts_the_signatures_that_go() {
    let mut s = two_with_a_shared_alias();
    // Not the empty one, and not the one that stays with b.
    assert_eq!(s.signatures_line("a").unwrap(), "Its 2 signatures will be deleted too.");
    assert_eq!(s.signatures_line("b").unwrap(), "Its signature will be deleted too.");
    s.set_signature("b", "b@example.com", "").unwrap();
    assert_eq!(s.signatures_line("b"), None);
    s.remove_account("a").unwrap();
    assert_eq!(s.signatures_line("b").unwrap(), "Its signature will be deleted too.", "the shared one goes with the last account");
    assert_eq!(s.signatures_line("a"), None);
}

#[test]
fn sec_29_an_account_added_again_starts_from_gmails_signature() {
    let mut s = two_with_a_shared_alias();
    s.remove_account("a").unwrap();
    let list = fini_provider::model::SendAsAlias { email: "a@example.com".into(), display_name: None, reply_to: None, signature_html: Some("Ann, new in Gmail".into()), is_primary: true, is_default: true, verified: true };
    s.add_account("a9", ProviderKind::Gmail, "a@example.com", "A", Ownership::Mine);
    assert!(s.apply_send_as("a9", &[list]));
    assert_eq!(s.signature_for("a@example.com").unwrap(), "Ann, new in Gmail");
}

// ───────────────────────── One name per account (D215) ─────────────────────────

/// Two accounts with the same name both show their address, until one of the
/// names changes or its account goes.
#[test]
fn set_07_two_accounts_with_one_name_show_their_addresses() {
    let mut s = Settings::default();
    s.add_account("a", ProviderKind::Gmail, "jo@gmail.com", "Personal", Ownership::Mine);
    s.add_account("b", ProviderKind::Gmail, "jo@work.example", "Work", Ownership::Mine);
    let shown = |s: &Settings| s.shown_names().into_iter().map(|(_, n)| n).collect::<Vec<_>>();
    assert_eq!(shown(&s), ["Personal", "Work"]);
    // No Description: the default name, and that is taken.
    s.add_account("c", ProviderKind::Gmail, "jo.two@gmail.com", " ", Ownership::Mine);
    assert_eq!(shown(&s), ["jo@gmail.com", "Work", "jo.two@gmail.com"]);
    s.account_mut("c").unwrap().name = " personal ".into();
    assert_eq!(shown(&s), ["jo@gmail.com", "Work", "jo.two@gmail.com"], "case and spaces make no other name");
    assert_eq!(s.account("a").unwrap().shown_name(), "Personal", "its own name is kept");
    s.account_mut("c").unwrap().name = "Second".into();
    assert_eq!(shown(&s), ["Personal", "Work", "Second"]);
    s.account_mut("c").unwrap().name = "Personal".into();
    s.remove_account("c");
    assert_eq!(shown(&s), ["Personal", "Work"]);
}

/// A settings file with a short label loads and keeps it; a new account gets
/// none; it goes with its account.
#[test]
fn set_07_an_old_short_label_is_kept_and_goes_with_its_account() {
    let mut s = Settings::parse(r#"{"accounts":[{"id":"a","address":"jo@work.example","name":"Work","label":"JOB"}]}"#).unwrap();
    s.add_account("b", ProviderKind::Gmail, "jo@gmail.com", "Personal", Ownership::Mine);
    let file = |s: &Settings| serde_json::to_value(s).unwrap()["accounts"].clone();
    assert_eq!(file(&s)[0]["label"], "JOB");
    assert!(file(&s)[1].get("label").is_none());
    schema::restore_pane(&mut s, Pane::Accounts);
    assert_eq!(file(&s)[0]["label"], "JOB", "Reset leaves it");
    s.remove_account("a");
    assert!(!serde_json::to_string(&s).unwrap().contains("JOB"));
}
