//! Drafts that change on another device (REQ-CMP-10). Gmail is the local
//! mock; "the phone" writes to it directly.

use super::*;
use fini_app::compose::composer::ComposerId;
use fini_app::compose::elsewhere::{both as both_changed, named, stays, Why, RECREATED, REPLACED};
use fini_app::compose::engine::{Done, AUTOSAVE_MS};
use fini_provider::ProviderError;

/// How the banner names a draft without a subject.
const NO_NAME: &str = "(no subject)";

/// The words Patrick approved (D268).
#[test]
fn cmp_10_the_banner_says_which_draft_it_is() {
    assert_eq!(both_changed("Plans"), "“Plans” was changed here and on another device. Both versions are in Drafts.");
    assert_eq!(stays("Plans", Why::Sent), "“Plans” was sent. Its draft was changed on another device, so that version is still in Drafts.");
    assert_eq!(stays("Plans", Why::Discarded), "You discarded “Plans”. It was changed on another device, so that version is still in Drafts.");
    assert_eq!(stays("Plans", Why::Moved), "“Plans” was also changed on another device. That version is still in Drafts of the account you changed it from.");
    assert_eq!(stays("Plans", Why::Other), "The other version of “Plans” was changed again on another device. It is still in Drafts.");
    assert_eq!((named("  Plans\r\n for\tMay "), named(" \n"), named("")), ("Plans for May".to_string(), NO_NAME.to_string(), NO_NAME.to_string()));
    // What changes the reading order is left out, and so are control characters; the cut counts what is left.
    assert_eq!((named("Plans \u{202e}for\u{202c} May"), named("\u{2066}Plans\u{2069}")), ("Plans for May".to_string(), "Plans".to_string()));
    assert_eq!((named("Pl\u{7}ans\u{0}"), named("\u{202e}\u{1b} \u{2068}\u{7f}\n")), ("Plans".to_string(), NO_NAME.to_string()));
    assert_eq!(named(&"\u{202e}a".repeat(80)), "a".repeat(80));
    // A letter, one with its accent apart, a family, a flag, a thumb with a skin tone.
    for c in ["é", "e\u{301}", "👨\u{200d}👩\u{200d}👧", "🇦🇺", "👍🏽"] {
        let eighty = c.repeat(80);
        assert_eq!((named(&eighty), named(&format!("{eighty}{c}"))), (eighty.clone(), format!("{eighty}…")), "{c}");
    }
}

/// What the phone wrote: another text, a Cc and a file.
fn phone(text: &str) -> Vec<u8> {
    format!(
        "From: pat@example.com\r\nTo: kate@client.example\r\nCc: lee@client.example\r\nSubject: From the phone\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n{text}\r\n--b\r\nContent-Type: application/pdf; name=\"terms.pdf\"\r\nContent-Disposition: attachment; filename=\"terms.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nAJ//Cg==\r\n--b--\r\n"
    )
    .into_bytes()
}

impl Env {
    fn on_phone(&self, draft: &str, raw: Vec<u8>) {
        self.rt.block_on(self.me.provider.update_draft(draft, &DraftContent { rfc822: raw, thread_id: None })).unwrap();
    }

    /// Each draft with the message it is now.
    fn ids(&self) -> Vec<(String, String)> {
        self.rt.block_on(self.me.provider.list_drafts()).unwrap().into_iter().map(|d| (d.provider_draft_id, d.provider_message_id)).collect()
    }

    fn sync(&self) {
        crate::compose::sync_all(&self.eng);
        self.pump();
    }

    fn texts(&self) -> Vec<String> {
        let mut v: Vec<String> = self.drafts(&self.me).iter().map(|(_, r)| compose::engine::strip_added(&text_part(r))).collect();
        v.sort();
        v
    }

    fn c(&self, id: ComposerId) -> compose::composer::Composer {
        self.eng.borrow().get(id).expect("composer").clone()
    }
}

/// A saved message "Mine" in a compose window: (window, composer, draft id).
fn saved(env: &Env) -> (WindowModel, ComposerId, String) {
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Mine");
    env.settle(&mut cw);
    let id = env.active(&cw);
    let d = env.ids();
    assert_eq!(d.len(), 1);
    assert!(!env.c(id).dirty());
    (cw, id, d[0].0.clone())
}

/// Changed on the phone, then here: the banner is up, both are in Gmail.
fn both(env: &Env) -> (WindowModel, ComposerId, String) {
    let (mut w, id, draft) = saved(env);
    env.on_phone(&draft, phone("Theirs"));
    env.type_body(&mut w, " too");
    env.settle(&mut w);
    env.settle(&mut w);
    assert_eq!(env.c(id).conflict.expect("banner").other_body, "Theirs");
    assert_eq!(env.texts(), ["Mine too", "Theirs"]);
    (w, id, draft)
}

fn host_text(w: &WindowModel) -> String {
    w.compose.as_ref().unwrap().draft.body.text.clone()
}

#[test]
fn cmp_10_a_save_writes_nothing_over_a_change_from_the_phone() {
    let env = env();
    let (mut w, id, draft) = both(&env);
    let theirs = env.ids().into_iter().find(|(d, _)| *d == draft).unwrap();
    // Typing on under the banner changes Fini's own draft, and only that.
    for s in [" and", " more"] {
        env.type_body(&mut w, s);
        env.settle(&mut w);
    }
    assert_eq!(env.texts(), ["Mine too and more", "Theirs"], "one second draft, not one per save");
    assert!(env.ids().contains(&theirs), "the phone's version is as it was");
    assert!(env.c(id).conflict.is_some());
    assert_eq!(host_text(&w), "Mine too and more");
}

#[test]
fn cmp_10_keep_this_leaves_one_draft() {
    let env = env();
    let (mut w, id, _) = both(&env);
    w.run("fini.compose.keep_this");
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Mine too"]);
    assert!(env.c(id).conflict.is_none());
    env.type_body(&mut w, "!");
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Mine too!"]);
}

#[test]
fn cmp_10_use_other_takes_all_of_it_and_leaves_one_draft() {
    let env = env();
    let (mut w, id, draft) = both(&env);
    let theirs = env.ids().into_iter().find(|(d, _)| *d == draft).unwrap();
    w.run("fini.compose.use_other");
    env.settle(&mut w);
    assert_eq!(env.ids(), [theirs], "and it is not written again");
    let c = env.c(id);
    assert_eq!((c.body.as_str(), c.subject.as_str(), c.cc.as_str()), ("Theirs", "From the phone", "lee@client.example"));
    assert_eq!((c.attachments[0].name.as_str(), c.attachments[0].bytes.as_slice()), ("terms.pdf", &[0u8, 159, 255, 10][..]));
    let host = &w.compose.as_ref().unwrap().draft;
    assert_eq!((host.body.text.as_str(), host.attachments.len()), ("Theirs", 1));
    // The next edit goes into that draft, with its Cc and file.
    env.type_body(&mut w, "!");
    env.settle(&mut w);
    let d = env.drafts(&env.me);
    assert_eq!((d.len(), d[0].0.as_str()), (1, draft.as_str()));
    assert!(header(&d[0].1, "Cc").unwrap().contains("lee@client.example"));
    assert!(String::from_utf8_lossy(&d[0].1).contains("terms.pdf"));
}

/// The other version is chosen while Fini's own is on its way to Gmail.
#[test]
fn cmp_10_use_other_during_a_save_leaves_one_draft() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    env.type_body(&mut w, " too");
    env.advance(AUTOSAVE_MS + 1);
    w.run("fini.compose.tick");
    // The look finds it; the second draft's save goes out, unanswered yet.
    for f in compose::engine::job_futures(&env.eng) {
        let d = env.rt.block_on(f).unwrap();
        env.eng.borrow_mut().apply(d);
    }
    let out: Vec<Done> = compose::engine::job_futures(&env.eng).into_iter().filter_map(|f| env.rt.block_on(f)).collect();
    assert_eq!(env.ids().len(), 2);
    w.run("fini.compose.use_other");
    for d in out {
        env.eng.borrow_mut().apply(d);
    }
    env.settle(&mut w);
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Theirs"]);
    assert_eq!(host_text(&w), "Theirs");
}

/// Nothing is deleted before Gmail has the text that was chosen.
#[test]
fn cmp_10_the_other_version_goes_only_once_the_chosen_one_is_saved() {
    let env = env();
    let (mut w, id, _) = both(&env);
    env.type_body(&mut w, " unsaved");
    env.me.gmail.script(Some("PUT"), "/drafts/", 500, "{}", None, 100);
    w.run("fini.compose.keep_this");
    env.settle(&mut w);
    assert!(env.c(id).dirty());
    assert_eq!(env.texts(), ["Mine too", "Theirs"]);
    env.me.gmail.with(|s| s.clear_scripts());
    env.advance(30_000); // the first wait after a failure (D225)
    env.settle(&mut w);
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Mine too unsaved"]);
}

#[test]
fn cmp_10_a_delete_that_fails_is_tried_again_without_a_word() {
    let env = env();
    let (mut w, _, _) = both(&env);
    env.read();
    env.me.gmail.script(Some("DELETE"), "/drafts/", 403, "{}", None, 2);
    w.run("fini.compose.keep_this");
    for _ in 0..2 {
        env.settle(&mut w);
        assert_eq!(env.texts().len(), 2);
        assert!(env.said().is_empty(), "{:?}", env.said());
        assert!(env.eng.borrow().busy(), "it is not forgotten");
        env.advance(30_000);
    }
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Mine too"]);
    assert!(!env.eng.borrow().busy());
}

#[test]
fn cmp_10_a_version_nobody_saw_is_not_deleted() {
    let env = env();
    let (mut w, _, draft) = both(&env);
    env.read();
    env.on_phone(&draft, phone("Theirs, later"));
    w.run("fini.compose.keep_this");
    env.settle(&mut w);
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Mine too", "Theirs, later"]);
    assert_eq!(env.said(), [stays(NO_NAME, Why::Other)]);
}

#[test]
fn cmp_10_gone_on_the_phone_the_text_stays() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.rt.block_on(env.me.provider.delete_draft(&draft)).unwrap();
    env.type_body(&mut w, " too");
    env.settle(&mut w);
    env.settle(&mut w);
    let c = env.c(id);
    assert_eq!((c.body.as_str(), c.warnings.as_slice()), ("Mine too", &[RECREATED.to_string()][..]));
    assert!(c.draft_gone, "Send asks first");
    assert_eq!(env.texts(), ["Mine too"]);
}

/// Only Gmail's word about the draft counts: any other answer writes nothing.
#[test]
fn cmp_10_a_look_that_fails_writes_nothing() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    let before = env.ids();
    env.me.gmail.script(Some("GET"), "/drafts/", 500, "{}", None, 100);
    env.type_body(&mut w, " too");
    env.settle(&mut w);
    env.me.gmail.with(|s| s.clear_scripts());
    env.advance(30_000); // the first wait after a failure (D225)
    assert_eq!(env.ids(), before);
    assert!(env.c(id).dirty() && env.c(id).conflict.is_none() && env.c(id).draft_id.is_some());
    env.settle(&mut w);
    env.settle(&mut w);
    assert_eq!(env.texts(), ["Mine too", "Theirs"]);
}

/// Gmail took the save, but its answer was lost: that is no other device.
#[test]
fn cmp_10_a_save_without_an_answer_is_finis_own() {
    for first in [true, false] {
        let env = env();
        let (mut w, id) = if first {
            let mut w = env.window();
            w.run("fini.compose");
            let mut cw = env.compose_window(&mut w);
            env.type_field(&mut cw, "kate@client.example");
            let id = env.active(&cw);
            env.pump_losing_answers();
            (cw, id)
        } else {
            let (mut w, id, _) = saved(&env);
            env.type_body(&mut w, " too");
            env.advance(AUTOSAVE_MS + 1);
            w.run("fini.compose.tick");
            env.pump_losing_answers();
            (w, id)
        };
        assert!(env.c(id).dirty());
        env.type_body(&mut w, " and on");
        env.settle(&mut w);
        env.settle(&mut w);
        assert!(env.c(id).conflict.is_none(), "first: {first}");
        assert_eq!(env.texts(), [host_text(&w)], "first: {first}: one draft");
        assert!(!env.c(id).dirty());
    }
}

impl Env {
    fn pump_losing_answers(&self) {
        for f in compose::engine::job_futures(&self.eng) {
            let Done::DraftSaved { composer, account, rev, result } = self.rt.block_on(f).unwrap() else { panic!("a save") };
            result.expect("Gmail took it");
            self.eng.borrow_mut().apply(Done::DraftSaved { composer, account, rev, result: Err(ProviderError::Offline("cut".into())) });
        }
    }
}

#[test]
fn cmp_10_an_open_draft_without_edits_takes_the_phones_version() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    let before = env.ids();
    env.eng.borrow_mut().get_mut(id).unwrap().show_bcc = true;
    env.sync();
    w.run("fini.compose.tick");
    let c = env.c(id);
    assert!(c.show_bcc, "a field the person opened stays open");
    assert_eq!((c.body.as_str(), c.subject.as_str(), c.cc.as_str(), c.show_cc), ("Theirs", "From the phone", "lee@client.example", true));
    assert_eq!((c.attachments.len(), c.warnings.as_slice()), (1, &[REPLACED.to_string()][..]));
    let host = &w.compose.as_ref().unwrap().draft;
    assert_eq!((host.body.text.as_str(), host.attachments.len()), ("Theirs", 1), "the window shows it");
    env.settle(&mut w);
    assert_eq!(env.ids(), before, "nothing is written");
    assert!(!env.eng.borrow().busy());
    // An edit goes on from there.
    env.type_body(&mut w, "!");
    env.settle(&mut w);
    assert_eq!(env.ids().len(), 1);
    let raw = env.drafts(&env.me).remove(0).1;
    assert_eq!(host_text(&w).replace('!', ""), "Theirs");
    assert!(text_part(&raw).contains(&host_text(&w)) && header(&raw, "Cc").is_some() && String::from_utf8_lossy(&raw).contains("terms.pdf"));
}

/// Letters still in the window when the phone's version arrives are kept.
#[test]
fn cmp_10_letters_typed_as_the_change_arrives_are_kept() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Body;
    w.edit(Some(" too"));
    assert!(!env.c(id).dirty(), "not in the composer yet");
    env.sync();
    w.run("fini.compose.tick");
    env.settle(&mut w);
    env.settle(&mut w);
    assert_eq!(host_text(&w), "Mine too");
    assert_eq!(env.texts(), ["Mine too", "Theirs"]);
    assert!(env.c(id).conflict.is_some());
}

/// A save that ends while its message can still be undone.
#[test]
fn cmp_10_undo_send_goes_on_from_the_last_save() {
    for answered in [true, false] {
        let env = env();
        let (mut w, id, _) = saved(&env);
        env.type_body(&mut w, " too");
        env.eng.borrow_mut().save_now(id);
        let out = compose::engine::job_futures(&env.eng);
        w.run("fini.send");
        for f in out {
            let Done::DraftSaved { composer, account, rev, result } = env.rt.block_on(f).unwrap() else { panic!("a save") };
            let result = if answered { result } else { Err(ProviderError::Offline("cut".into())) };
            env.eng.borrow_mut().apply(Done::DraftSaved { composer, account, rev, result });
        }
        let key = env.eng.borrow().sends[0].key.clone();
        env.eng.borrow_mut().cancel_hold(&key).unwrap();
        env.eng.borrow_mut().get_mut(id).unwrap().body.push_str(" and on");
        env.eng.borrow_mut().edited(id);
        env.eng.borrow_mut().save_now(id);
        env.pump();
        assert!(env.c(id).conflict.is_none(), "answered: {answered}");
        assert_eq!(env.texts(), ["Mine too and on"], "answered: {answered}");
    }
}

/// A version with formatting Markdown cannot keep still asks (REQ-CMP-55).
#[test]
fn cmp_10_a_formatted_version_asks_before_an_edit() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.on_phone(&draft, b"From: pat@example.com\r\nTo: kate@client.example\r\nSubject: S\r\nContent-Type: text/html\r\n\r\n<div>Hello <font color=\"#cc0000\">there</font></div>\r\n".to_vec());
    let before = env.ids();
    env.sync();
    w.run("fini.compose.tick");
    env.type_body(&mut w, "!");
    env.settle(&mut w);
    assert!(env.c(id).asks());
    assert_eq!(env.ids(), before);
    w.run("fini.compose.formatting.cancel");
    env.settle(&mut w);
    assert_eq!((env.c(id).dirty(), env.ids()), (false, before));
}

#[test]
fn cmp_10_a_closed_draft_opens_as_the_phone_left_it() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    w.run("window.close");
    env.pump();
    // With and without a list of drafts in between.
    for (text, listed) in [("Theirs", true), ("Theirs again", false)] {
        env.on_phone(&draft, phone(text));
        if listed {
            env.sync();
            assert!(env.eng.borrow().get(id).is_none(), "the old text is not kept");
        }
        let mut w = env.window();
        env.open_draft(&mut w, &draft);
        let mut cw = env.compose_window(&mut w);
        let c = env.c(env.active(&cw));
        assert_eq!((c.body.as_str(), c.cc.as_str(), c.attachments.len()), (text, "lee@client.example", 1));
        cw.run("window.close");
        env.pump();
    }
}

/// The phone kept the draft's Message-ID, and the first save of Fini's own
/// version gets no answer: the two are not taken for each other.
#[test]
fn cmp_10_the_second_draft_has_an_id_of_its_own() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    let raw = String::from_utf8(env.drafts(&env.me).remove(0).1).unwrap();
    env.on_phone(&draft, raw.replace("Mine", "Theirs").into_bytes());
    env.type_body(&mut w, " too");
    env.advance(AUTOSAVE_MS + 1);
    w.run("fini.compose.tick");
    for f in compose::engine::job_futures(&env.eng) {
        let d = env.rt.block_on(f).unwrap();
        env.eng.borrow_mut().apply(d);
    }
    let theirs = env.ids().remove(0);
    env.me.gmail.script(Some("POST"), "/drafts", 500, "{}", None, 100);
    env.pump();
    assert!(env.c(id).draft_id.is_none());
    env.me.gmail.with(|s| s.clear_scripts());
    env.advance(30_000); // the first wait after a failure (D225)
    env.settle(&mut w);
    assert_eq!(env.ids().len(), 2, "the next try saves it");
    assert!(env.ids().contains(&theirs));
    let c = env.c(id);
    assert_eq!(c.conflict.unwrap().draft, draft, "one conflict, still about the phone's");
    assert!(c.draft_id.is_some_and(|d| d != draft));
    let mut names: Vec<_> = env.drafts(&env.me).iter().filter_map(|(_, raw)| fini_mime::ParsedMessage::parse(raw).headers.into_iter().find(|h| h.name.eq_ignore_ascii_case("Message-ID"))).map(|h| h.value).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 2, "each has its own Message-ID: {names:?}");
}

/// Undo Send in a new run: it still knows which version it was.
#[test]
fn cmp_10_undo_send_after_a_relaunch_writes_nothing_over_the_phone() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    w.run("fini.send");
    env.on_phone(&draft, phone("Theirs"));
    let theirs = env.ids().remove(0);
    let (_, eng) = relaunch(&env, 1_000);
    let key = eng.borrow().sends[0].key.clone();
    let (id, _) = eng.borrow_mut().cancel_hold(&key).unwrap();
    eng.borrow_mut().get_mut(id).unwrap().body.push_str(" too");
    eng.borrow_mut().edited(id);
    eng.borrow_mut().save_now(id);
    env.rt.block_on(compose::pump(&eng));
    assert!(env.ids().contains(&theirs));
    assert_eq!(env.texts(), ["Mine too", "Theirs"]);
}

/// Closing saves; when that finds another version no window can show it.
#[test]
fn cmp_10_a_conflict_found_after_closing_is_said_and_asked_when_opened() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    env.type_body(&mut w, " too");
    w.run("window.close");
    env.pump();
    assert_eq!(env.texts(), ["Mine too", "Theirs"]);
    assert_eq!(env.said(), [both_changed(NO_NAME)]);
    let mine = env.ids().into_iter().find(|(d, _)| *d != draft).unwrap().0;
    let mut w = env.window();
    env.open_draft(&mut w, &mine);
    let mut cw = env.compose_window(&mut w);
    assert!(env.c(env.active(&cw)).conflict.is_some());
    cw.run("fini.compose.keep_this");
    env.settle(&mut cw);
    assert_eq!(env.texts(), ["Mine too"]);
}

/// A message that cannot be read just now is no empty message.
#[test]
fn cmp_10_an_unreadable_message_blanks_nothing() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    env.me.gmail.script(Some("GET"), "/messages/", 500, "{}", None, 100);
    env.sync();
    w.run("fini.compose.tick");
    let c = env.c(id);
    assert_eq!((c.body.as_str(), c.to.as_str(), host_text(&w).as_str()), ("Mine", "kate@client.example", "Mine"));
    assert!(env.eng.borrow().known_drafts.iter().any(|k| k.draft == draft), "it is still known");
    env.me.gmail.with(|s| s.clear_scripts());
    env.sync();
    w.run("fini.compose.tick");
    assert_eq!(env.c(id).body, "Theirs");
}

/// A list that was read before a save, and arrives after it.
#[test]
fn cmp_10_an_old_list_changes_nothing() {
    let env = env();
    let (mut w, id, _) = saved(&env);
    crate::compose::sync_all(&env.eng);
    let old: Vec<Done> = compose::engine::job_futures(&env.eng).into_iter().filter_map(|f| env.rt.block_on(f)).collect();
    env.type_body(&mut w, " too");
    env.settle(&mut w);
    let known = env.eng.borrow().known_drafts[0].message.clone();
    for d in old {
        env.eng.borrow_mut().apply(d);
    }
    w.run("fini.compose.tick");
    assert_eq!((env.c(id).body.as_str(), host_text(&w).as_str()), ("Mine too", "Mine too"));
    assert!(env.c(id).conflict.is_none() && env.c(id).warnings.is_empty());
    assert_eq!(env.eng.borrow().known_drafts[0].message, known);
}

/// A list can lack a draft for a while: one that is open here stays known.
#[test]
fn cmp_10_a_list_without_an_open_draft_does_not_forget_it() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.me.gmail.with(|s| s.drafts_list_lags = true);
    env.sync();
    assert!(env.eng.borrow().known_drafts.iter().any(|k| k.draft == draft));
    w.run("fini.compose.tick");
    assert_eq!((env.c(id).body.as_str(), env.c(id).draft_id.as_deref()), ("Mine", Some(draft.as_str())));
}

// --------------------------------- a draft is looked at before it is deleted

/// What was on screen is sent; the phone's change stays in Drafts.
#[test]
fn cmp_10_send_leaves_a_draft_that_changed_on_the_phone() {
    for relaunched in [false, true] {
        let env = env();
        let (mut w, _, draft) = saved(&env);
        w.run("fini.send");
        env.on_phone(&draft, phone("Theirs"));
        let before = env.ids();
        let (shared, eng) = if relaunched {
            let (shared, eng) = relaunch(&env, 1_000);
            eng.borrow_mut().advance(10_001);
            for _ in 0..2 {
                compose::tick_engine(&shared, &eng);
                env.rt.block_on(compose::pump(&eng));
            }
            (shared, eng)
        } else {
            env.advance(10_001);
            tick(&env);
            (env.shared.clone(), env.eng.clone())
        };
        let sent = env.sent(&env.me);
        assert_eq!(sent.len(), 1, "relaunched: {relaunched}");
        assert!(text_part(&sent[0]).starts_with("Mine"));
        assert_eq!(env.ids(), before, "relaunched: {relaunched}");
        // The banner has it with the next tick.
        compose::tick_engine(&shared, &eng);
        assert_eq!(shared.borrow().mailbox.notices, [stays(NO_NAME, Why::Sent)]);
        assert!(!eng.borrow().busy() && eng.borrow().sends.is_empty());
    }
}

/// Without a change the draft goes, whatever Fini still knows of it.
#[test]
fn cmp_10_send_deletes_its_own_draft() {
    // As it is; its last save unanswered; an Outbox file of an older Fini.
    for case in ["saved", "unanswered", "older file"] {
        let env = env();
        let (mut w, id, _) = saved(&env);
        if case == "unanswered" {
            env.type_body(&mut w, " too");
            env.eng.borrow_mut().save_now(id);
            env.pump_losing_answers();
            env.type_body(&mut w, " and on");
            env.eng.borrow_mut().take_jobs();
        }
        w.run("fini.send");
        if case == "older file" {
            let mut e = env.eng.borrow_mut();
            let mut v = serde_json::to_value(&e.sends[0]).unwrap();
            v.as_object_mut().unwrap().remove("seen").expect("written now");
            e.sends[0] = serde_json::from_value(v).unwrap();
        }
        env.advance(10_001);
        tick(&env);
        assert_eq!(env.sent(&env.me).len(), 1, "{case}");
        assert!(env.ids().is_empty(), "{case}");
        assert!(env.said().is_empty(), "{case}: {:?}", env.said());
    }
}

/// A look that fails deletes nothing, and is made again.
#[test]
fn cmp_10_a_draft_is_never_deleted_unseen() {
    for send in [true, false] {
        let env = env();
        let (mut w, _, _) = saved(&env);
        if send {
            w.run("fini.send");
            env.advance(10_001);
            compose::tick_engine(&env.shared, &env.eng);
            for f in compose::engine::job_futures(&env.eng) {
                let d = env.rt.block_on(f).unwrap();
                env.me.gmail.script(Some("GET"), "/drafts/", 500, "{}", None, 100);
                env.eng.borrow_mut().apply(d);
            }
            assert_eq!(env.sent(&env.me).len(), 1);
        } else {
            env.me.gmail.script(Some("GET"), "/drafts/", 500, "{}", None, 100);
            w.run("fini.compose.discard");
        }
        env.pump();
        assert_eq!(env.ids().len(), 1, "send: {send}");
        assert_eq!(env.me.gmail.count_prefix("DELETE", "/drafts/"), 0, "send: {send}");
        assert!(env.said().is_empty(), "{:?}", env.said());
        env.me.gmail.with(|s| s.clear_scripts());
        env.advance(30_000);
        tick(&env);
        assert!(env.ids().is_empty(), "send: {send}");
        assert!(!env.eng.borrow().busy());
    }
}

#[test]
fn cmp_10_discard_leaves_a_draft_that_changed_on_the_phone() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    let before = env.ids();
    w.run("fini.compose.discard");
    env.pump();
    assert_eq!(env.ids(), before);
    assert_eq!(env.said(), [stays(NO_NAME, Why::Discarded)]);
    // Undo brings Fini's text back, in a draft of its own.
    let mut w = env.window();
    w.run("fini.undo");
    env.pump();
    assert_eq!(env.texts(), ["Mine", "Theirs"]);
    assert!(env.ids().contains(&before[0]));
}

/// Discarded while its first save is on the way: that draft goes too.
#[test]
fn cmp_10_discard_during_the_first_save_leaves_no_draft() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    let out = compose::engine::job_futures(&env.eng);
    assert_eq!(out.len(), 1);
    cw.run("fini.compose.discard");
    for f in out {
        let d = env.rt.block_on(f).unwrap();
        env.eng.borrow_mut().apply(d);
    }
    assert_eq!(env.ids().len(), 1);
    env.pump();
    assert!(env.ids().is_empty());
}

/// Another From in another account: the text goes along, the phone's stays.
#[test]
fn cmp_10_a_move_leaves_a_draft_that_changed_on_the_phone() {
    let env = env();
    let (_, id, draft) = saved(&env);
    env.on_phone(&draft, phone("Theirs"));
    assert!(env.eng.borrow_mut().set_from(id, "pat@deverge.example"));
    env.pump();
    assert_eq!(env.texts(), ["Theirs"]);
    let there = env.drafts(&env.dev);
    assert_eq!(there.len(), 1);
    assert!(text_part(&there[0].1).starts_with("Mine"));
    assert_eq!(env.said(), [stays(NO_NAME, Why::Moved)]);
}

/// Discarded while a save is on the way, which reaches Gmail: that is Fini's
/// own version, not a change from the phone.
#[test]
fn cmp_10_discard_knows_the_save_on_the_way() {
    let env = env();
    let (mut w, id, _) = saved(&env);
    env.type_body(&mut w, " too");
    env.eng.borrow_mut().save_now(id);
    for f in compose::engine::job_futures(&env.eng) {
        // Its answer never comes.
        env.rt.block_on(f).unwrap();
    }
    w.run("fini.compose.discard");
    env.pump();
    assert!(env.ids().is_empty());
    assert!(env.said().is_empty(), "{:?}", env.said());
}

/// The phone's version has no Cc; the Cc field the person opened stays.
#[test]
fn cmp_10_an_opened_cc_field_stays_open() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.eng.borrow_mut().get_mut(id).unwrap().show_cc = true;
    let theirs = String::from_utf8(phone("Theirs")).unwrap().replace("Cc: lee@client.example\r\n", "");
    env.on_phone(&draft, theirs.into_bytes());
    env.sync();
    w.run("fini.compose.tick");
    let c = env.c(id);
    assert_eq!((c.body.as_str(), c.cc.as_str(), c.show_cc), ("Theirs", "", true));
}

// ------------------------------------------- a delete never takes the text

impl Env {
    /// A save of " too" that reached Gmail with no answer, then no way to look.
    fn unanswered_and_cut_off(&self, w: &mut WindowModel, id: ComposerId) {
        self.type_body(w, " too");
        self.eng.borrow_mut().save_now(id);
        self.pump_losing_answers();
        self.me.gmail.script(Some("GET"), "/drafts/", 500, "{}", None, 100);
    }

    /// Gmail answers again, and every delete that waits is tried.
    fn reachable_again(&self) {
        self.me.gmail.with(|s| s.clear_scripts());
        self.pump();
        for _ in 0..3 {
            self.advance(30_000);
            tick(self);
        }
        assert!(!self.eng.borrow().busy());
    }

    /// One draft is left, it has the text, and it is the composer's.
    fn one_draft(&self, id: ComposerId, text: &str) {
        assert_eq!(self.texts(), [text]);
        let c = self.c(id);
        assert!(!c.dirty(), "saved");
        assert_eq!(c.draft_id.as_ref(), Some(&self.ids()[0].0));
    }
}

#[test]
fn cmp_10_undo_discard_after_a_save_without_an_answer_keeps_the_text() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.unanswered_and_cut_off(&mut w, id);
    w.run("fini.compose.discard");
    env.pump();
    let mut w = env.window();
    w.run("fini.undo");
    env.reachable_again();
    env.one_draft(id, "Mine too");
    assert_ne!(env.ids()[0].0, draft, "a draft of its own");
}

#[test]
fn cmp_10_a_move_there_and_back_keeps_the_text() {
    // The other account takes the text, or cannot be reached.
    for saved_there in [true, false] {
        let env = env();
        let (mut w, id, draft) = saved(&env);
        let home = env.c(id).from.clone();
        env.unanswered_and_cut_off(&mut w, id);
        if !saved_there {
            env.dev.gmail.script(Some("POST"), "/drafts", 500, "{}", None, 100);
        }
        assert!(env.eng.borrow_mut().set_from(id, "pat@deverge.example"));
        env.pump();
        assert!(env.eng.borrow_mut().set_from(id, &home));
        env.reachable_again();
        env.one_draft(id, "Mine too");
        assert_ne!(env.ids()[0].0, draft, "a draft of its own");
        assert!(env.drafts(&env.dev).is_empty());
    }
}

/// The answer to a save from before the undo, or the move, comes after it.
#[test]
fn cmp_10_a_late_answer_does_not_bring_the_old_draft_back() {
    for moved in [false, true] {
        for late in [false, true] {
            let env = env();
            let (mut w, id, _) = saved(&env);
            let home = env.c(id).from.clone();
            env.type_body(&mut w, " too");
            env.eng.borrow_mut().save_now(id);
            let old: Vec<_> = compose::engine::job_futures(&env.eng).into_iter().map(|f| env.rt.block_on(f).unwrap()).collect();
            assert_eq!(old.len(), 1);
            if moved {
                assert!(env.eng.borrow_mut().set_from(id, "pat@deverge.example"));
                assert!(env.eng.borrow_mut().set_from(id, &home));
            } else {
                w.run("fini.compose.discard");
                let mut w = env.window();
                w.run("fini.undo");
            }
            if late {
                env.pump();
            }
            for d in old {
                env.eng.borrow_mut().apply(d);
            }
            env.reachable_again();
            println!("moved: {moved}, late: {late}");
            env.one_draft(id, "Mine too");
            assert!(env.drafts(&env.dev).is_empty());
        }
    }
}

/// Its delete failed and waits; the person opens it from Drafts meanwhile.
#[test]
fn cmp_10_a_draft_opened_again_is_not_deleted() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    env.me.gmail.script(Some("GET"), "/drafts/", 500, "{}", None, 100);
    w.run("fini.compose.discard");
    env.pump();
    env.me.gmail.with(|s| s.clear_scripts());
    let mut w = env.window();
    env.open_draft(&mut w, &draft);
    let cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    env.reachable_again();
    env.one_draft(id, "Mine");
    assert_eq!(env.ids()[0].0, draft);
}

/// The delete is queued, not sent, when the window takes the fetched draft.
#[test]
fn cmp_10_a_queued_delete_is_called_off() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    env.me.gmail.script(Some("GET"), "/drafts/", 500, "{}", None, 100);
    w.run("fini.compose.discard");
    env.pump();
    env.me.gmail.with(|s| s.clear_scripts());
    env.advance(29_900);
    let mut w = env.window();
    w.run_arg("fini.draft.open", Some(&draft));
    env.pump();
    env.advance(100);
    env.eng.borrow_mut().autosave();
    w.run("fini.compose.tick");
    assert!(env.eng.borrow().draft_here(&draft).is_some(), "it is open");
    env.pump();
    assert_eq!(env.me.gmail.count_prefix("DELETE", "/drafts/"), 0);
    assert_eq!(env.ids()[0].0, draft);
}

/// The delete is on its way already when the draft is opened: the text is
/// saved again.
#[test]
fn cmp_10_a_delete_on_its_way_takes_no_open_text() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    w.run("fini.compose.discard");
    let on_its_way = compose::engine::job_futures(&env.eng);
    assert_eq!(on_its_way.len(), 1);
    let mut w = env.window();
    env.open_draft(&mut w, &draft);
    let cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    for f in on_its_way {
        let d = env.rt.block_on(f).unwrap();
        env.eng.borrow_mut().apply(d);
    }
    env.reachable_again();
    env.one_draft(id, "Mine");
}

/// The same with formatting Fini cannot keep: it comes back as it was.
#[test]
fn cmp_10_a_delete_on_its_way_takes_no_formatting() {
    let env = env();
    let (mut w, _, draft) = saved(&env);
    let raw = "From: pat@example.com\r\nTo: kate@client.example\r\nSubject: Red\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n<p><span style=\"color:#ff0000\">Mine</span></p>\r\n";
    env.on_phone(&draft, raw.into());
    env.sync();
    w.run("window.close");
    let mut w = env.window();
    env.open_draft(&mut w, &draft);
    let mut cw = env.compose_window(&mut w);
    assert!(env.c(env.active(&cw)).formatted.is_some());
    cw.run("fini.compose.discard");
    let on_its_way = compose::engine::job_futures(&env.eng);
    assert_eq!(on_its_way.len(), 1);
    let mut w = env.window();
    env.open_draft(&mut w, &draft);
    for f in on_its_way {
        let d = env.rt.block_on(f).unwrap();
        env.eng.borrow_mut().apply(d);
    }
    env.reachable_again();
    let d = env.drafts(&env.me);
    assert_eq!(d.len(), 1);
    assert!(String::from_utf8_lossy(&d[0].1).contains("color:#ff0000"));
}

/// "Keep this", then another account before the text is saved: the other
/// version is deleted only once Gmail has the text.
#[test]
fn cmp_10_a_move_after_the_choice_deletes_nothing_too_early() {
    let env = env();
    let (mut w, id, _) = both(&env);
    env.type_body(&mut w, " and on");
    for a in [&env.me, &env.dev] {
        a.gmail.script(Some("POST"), "/drafts", 500, "{}", None, 100);
        a.gmail.script(Some("PUT"), "/drafts/", 500, "{}", None, 100);
    }
    env.eng.borrow_mut().resolve_conflict(id, true);
    assert!(env.eng.borrow_mut().set_from(id, "pat@deverge.example"));
    env.pump();
    assert!(env.c(id).dirty());
    assert!(env.texts().contains(&"Theirs".to_string()), "nothing has the text yet");
    env.dev.gmail.with(|s| s.clear_scripts());
    env.reachable_again();
    assert!(env.ids().is_empty());
    let there = env.drafts(&env.dev);
    assert_eq!(there.len(), 1);
    assert!(text_part(&there[0].1).starts_with("Mine too and on"));
}

// ----------------------- a draft with formatting, put back after a discard

const RED: &str = "From: pat@example.com\r\nTo: kate@client.example\r\nSubject: Red\r\nMessage-ID: <red@phone.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n<p><span style=\"color:#ff0000\">Mine</span></p>\r\n";

/// Discarded, deleted in Gmail, and undone while Gmail takes no new draft:
/// the text is nowhere but here.
fn red_only_here(env: &Env) -> (WindowModel, ComposerId) {
    let (mut w, _, draft) = saved(env);
    env.on_phone(&draft, RED.into());
    env.sync();
    w.run("window.close");
    let mut w = env.window();
    env.open_draft(&mut w, &draft);
    let mut cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    cw.run("fini.compose.discard");
    env.pump();
    assert!(env.ids().is_empty());
    env.me.gmail.script(Some("POST"), "/drafts", 500, "{}", None, 100);
    let mut w = env.window();
    w.run("fini.undo");
    env.pump();
    assert!(env.ids().is_empty());
    let cw = env.compose_window(&mut w);
    assert_eq!(env.active(&cw), id);
    let c = env.c(id);
    assert!(c.dirty() && !c.asks(), "unsaved, and nothing is asked");
    assert!(env.eng.borrow().busy(), "it is tried again");
    (cw, id)
}

impl Env {
    fn red_is_saved(&self) {
        let d = self.drafts(&self.me);
        assert_eq!(d.len(), 1);
        assert_eq!(String::from_utf8_lossy(&d[0].1), RED, "byte for byte");
    }
}

#[test]
fn cmp_10_formatting_put_back_is_saved_when_gmail_takes_it() {
    let env = env();
    let (_, id) = red_only_here(&env);
    env.reachable_again();
    env.red_is_saved();
    let c = env.c(id);
    assert!(!c.dirty() && c.formatted.is_some());
    assert_eq!(c.draft_id.as_ref(), Some(&env.ids()[0].0));
}

#[test]
fn cmp_10_formatting_put_back_outlives_its_window() {
    let env = env();
    let (mut w, id) = red_only_here(&env);
    w.run("window.close");
    assert!(env.eng.borrow().closed.contains(&id), "no question holds the window");
    env.reachable_again();
    env.red_is_saved();
}

/// Its save reached Gmail, the answer did not: no second draft.
#[test]
fn cmp_10_formatting_put_back_is_saved_once() {
    let env = env();
    let (_, id) = red_only_here(&env);
    env.me.gmail.with(|s| s.clear_scripts());
    env.eng.borrow_mut().take_jobs();
    env.eng.borrow_mut().save_now(id);
    env.pump_losing_answers();
    env.reachable_again();
    env.red_is_saved();
}

/// An edit asks as ever. The original is saved meanwhile, and Cancel ends there.
#[test]
fn cmp_10_formatting_put_back_and_edited_still_asks() {
    let env = env();
    let (mut w, id) = red_only_here(&env);
    env.type_body(&mut w, " too");
    // A save from before the edit fails; the next one is made after it.
    env.pump();
    env.eng.borrow_mut().take_jobs();
    let c = env.c(id);
    assert!(c.asks() && !c.saving);
    assert!(env.eng.borrow().busy(), "the original is still tried");
    env.reachable_again();
    env.red_is_saved();
    assert!(env.c(id).asks(), "the edit still waits for the answer");
    w.run("fini.compose.formatting.cancel");
    let before = env.ids();
    env.sync();
    w.run("fini.compose.tick");
    env.pump();
    assert_eq!(env.ids(), before);
    let c = env.c(id);
    assert!(!c.dirty() && c.warnings.iter().all(|w| w != REPLACED), "{:?}", c.warnings);
}

/// Sent without its formatting, and undone: the text is saved.
#[test]
fn cmp_10_formatting_put_back_survives_undo_send() {
    let env = env();
    let (mut w, id) = red_only_here(&env);
    w.run("fini.send");
    assert!(env.eng.borrow().sends.is_empty(), "Send asks first");
    w.run("fini.send");
    let key = env.eng.borrow().sends[0].key.clone();
    env.eng.borrow_mut().cancel_hold(&key).unwrap();
    env.reachable_again();
    env.one_draft(id, "Mine");
    assert!(env.sent(&env.me).is_empty());
}

// ------------------------------------------------------ the list of drafts

/// However many there are: one request, and only a draft that is open here
/// and changed there is downloaded.
#[test]
fn cmp_10_a_list_downloads_only_what_is_open_and_changed() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    for _ in 0..40 {
        env.rt.block_on(env.me.provider.create_draft(&DraftContent { rfc822: phone("Another"), thread_id: None })).unwrap();
    }
    let got = || (env.me.gmail.count_prefix("GET", "/drafts"), env.me.gmail.count_prefix("GET", "/messages/"));
    let (lists, texts) = got();
    env.sync();
    env.sync();
    assert_eq!(got(), (lists + 2, texts), "nothing changed");
    assert_eq!(env.eng.borrow().known_drafts.len(), 41);
    env.on_phone(&draft, phone("Theirs"));
    env.sync();
    w.run("fini.compose.tick");
    assert_eq!(got(), (lists + 3, texts + 1));
    assert_eq!(env.c(id).body, "Theirs");
    env.sync();
    assert_eq!(got(), (lists + 4, texts + 1), "once");
}

/// Two lists are out, and the older one arrives last.
#[test]
fn cmp_10_an_older_list_that_arrives_last_changes_nothing() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    let list = || {
        crate::compose::sync_all(&env.eng);
        compose::engine::job_futures(&env.eng).into_iter().map(|f| env.rt.block_on(f).unwrap()).collect::<Vec<_>>()
    };
    env.on_phone(&draft, phone("First"));
    let older = list();
    env.on_phone(&draft, phone("Second"));
    let newer = list();
    for d in newer.into_iter().chain(older) {
        env.eng.borrow_mut().apply(d);
        w.run("fini.compose.tick");
    }
    assert_eq!(env.c(id).body, "Second");
}

/// A list asked for before a draft was first saved lacks it, and says nothing
/// about it, also when its text is not in a window any more.
#[test]
fn cmp_10_a_list_from_before_the_first_save_does_not_forget_the_draft() {
    let env = env();
    crate::compose::sync_all(&env.eng);
    let early: Vec<_> = compose::engine::job_futures(&env.eng).into_iter().map(|f| env.rt.block_on(f).unwrap()).collect();
    let (_, id, draft) = saved(&env);
    env.eng.borrow_mut().composers.remove(&id);
    for d in early {
        env.eng.borrow_mut().apply(d);
    }
    let known = |e: &compose::EngineRef| e.borrow().known_drafts.iter().any(|k| k.draft == draft);
    assert!(known(&env.eng));
    // One asked for since does count.
    env.me.gmail.with(|s| s.drafts_list_lags = true);
    env.sync();
    assert!(!known(&env.eng));
}

/// Syncs that end while a list still waits ask for one list, not for many.
#[test]
fn cmp_10_one_list_of_an_account_waits_at_a_time() {
    let env = env();
    env.pump();
    for _ in 0..3 {
        crate::compose::sync_all(&env.eng);
    }
    let e = env.eng.borrow();
    let lists = e.jobs.iter().filter(|j| matches!(j, compose::engine::Job::ListDrafts { .. })).count();
    assert_eq!(lists, e.backends.len());
}

/// Draft ids are an account's own: the other one's list says nothing about
/// a draft here that has the same id.
#[test]
fn cmp_10_a_list_of_another_account_changes_nothing() {
    let env = env();
    let (mut w, id, draft) = saved(&env);
    env.rt.block_on(env.dev.provider.create_draft(&DraftContent { rfc822: phone("Dev's"), thread_id: None })).unwrap();
    let (mut d, raw) = {
        let d = env.rt.block_on(env.dev.provider.list_drafts()).unwrap().remove(0);
        (d, phone("Dev's"))
    };
    d.provider_draft_id = draft;
    let dev = env.eng.borrow().backends.keys().find(|a| a.as_str() == "dev").unwrap().clone();
    env.eng.borrow_mut().apply(Done::Drafts { account: dev, since: u64::MAX, result: Ok(vec![(d, Some(raw))]) });
    w.run("fini.compose.tick");
    let c = env.c(id);
    assert_eq!((c.body.as_str(), c.warnings.len()), ("Mine", 0));
}
