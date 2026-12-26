//! Temporary: what a Done costs on 20,000 messages, and what of it is the mirror.
use fini_app::integration::mirror::mirror_triage;
use fini_app::state::mailbox::Mailbox;
use fini_core::{Account, AccountId, Address, MailClass, Message, Ownership, ProviderKind, TriageAction};
use fini_rules::{MailItem, SenderKey};
use fini_triage::{AccountInfo, ThreadKey, Triage};
use std::time::Instant;

const NOW: i64 = 1_800_000_000_000;

#[test]
fn done_on_20k() {
    let accounts = ["me", "dev"];
    let mut t = Triage::with_defaults();
    for a in accounts {
        t.add_account(AccountInfo::new(Account::new(AccountId::new(a), &format!("{a}@own.example"), ProviderKind::Gmail, Ownership::Mine), a, "blue"));
        // 1,500 senders let in per account; 100 more are strangers and wait.
        for s in 0..1500 {
            t.screener.account_mut(&AccountId::new(a)).screened_in.insert(SenderKey::Address(format!("sender{s}@mail.example")));
        }
    }
    for i in 0..20_000usize {
        let id = format!("m{i}");
        let mut m = Message::fixture(&id, &format!("t{}", i / 2), accounts[(i / 2) % 2]);
        let s = if i % 200 < 2 { 1500 + (i / 200) % 100 } else { (i / 2) % 1500 };
        m.from = Address::new(Some(&format!("Sender {s}")), &format!("sender{s}@mail.example"));
        m.date_ms = NOW - i as i64 * 60_000;
        t.ingest(MailItem::new(m), NOW);
    }
    let mut mb = Mailbox::default();
    mirror_triage(&t, &mut mb);
    let waiting: usize = mb.screener_waiting.values().sum();
    let ms = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        format!("{:.2} ({:.2}-{:.2})", v[v.len() / 2], v[0], v[v.len() - 1])
    };
    let (mut act, mut mir, mut allow) = (vec![], vec![], vec![]);
    for n in 0..21 {
        let i = 21 + n * 7; // ordinary threads
        let k = ThreadKey::new(accounts[i % 2], format!("t{i}"));
        let t0 = Instant::now();
        t.act(TriageAction::Done, &[k], NOW);
        let t1 = Instant::now();
        mirror_triage(&t, &mut mb);
        act.push((t1 - t0).as_secs_f64() * 1e3);
        mir.push(t1.elapsed().as_secs_f64() * 1e3);
    }
    for n in 0..11 {
        t.screen_out(&AccountId::new("me"), &SenderKey::Address(format!("sender{}@mail.example", 700 + n * 2)), NOW);
        let t1 = Instant::now();
        mirror_triage(&t, &mut mb);
        allow.push(t1.elapsed().as_secs_f64() * 1e3);
    }
    let _ = MailClass::Important;
    println!(
        "BENCH20K messages {} allowed {} waiting {waiting} | ms, median (range): Done itself {} | mirror after a Done {} | mirror after a Block {}",
        t.inbox.message_count(),
        mb.allowed.len(),
        ms(act),
        ms(mir),
        ms(allow)
    );
}
