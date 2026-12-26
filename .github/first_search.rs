//! Scratch measurement, not part of the product: what a first search costs.
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::views::main::model::{Shared, WindowModel};
use fini_core::class::MailClass;
use std::cell::RefCell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

fn big(n: usize) -> Mailbox {
    let mut b = Builder::default().account("me", "ME", "me@personal.example").account("dev", "DEV", "patrick@deverge.example").account("cla", "CLA", "patrick@client-a.example");
    let senders = ["Ann Lee", "Bob Stone", "GitHub", "Vercel", "Linear", "Acme Legal", "Stripe", "Notion"];
    let accounts = ["me", "dev", "cla"];
    let classes = [MailClass::Important, MailClass::Important, MailClass::Notification, MailClass::Marketing, MailClass::Critical];
    for i in 0..n {
        b = b.thread(accounts[i % 3], &format!("t{i:05}"), senders[i % senders.len()], &format!("Subject {i}"), classes[i % classes.len()].clone(), &[]);
    }
    b.build()
}
fn ms(t: Instant) -> f64 { t.elapsed().as_secs_f64() * 1e3 }
fn med(mut v: Vec<f64>) -> String { v.sort_by(f64::total_cmp); format!("{:.2} ({:.2}-{:.2})", v[v.len() / 2], v[0], v[v.len() - 1]) }
/// `hay` contains `needle` (already lower case), as to_lowercase().contains().
fn has(hay: &str, needle: &str) -> bool {
    if !hay.is_ascii() || !needle.is_ascii() { return hay.to_lowercase().contains(needle); }
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

#[test]
fn first_search() {
    let n: usize = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(50_000);
    let mb = big(n);
    let mut m = WindowModel::new(Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini)))), WindowKind::Viewer);
    m.width = 1300.0;
    let mut search = |m: &mut WindowModel, q: &str| {
        let t = Instant::now();
        m.go(View::Search(q.into()));
        let hits = m.rows().len();
        let e = ms(t);
        m.run("fini.history.back");
        (e, hits)
    };
    for round in 0..3 {
        m.shared.borrow_mut().mailbox.touch();
        let v: Vec<String> = (0..20).map(|_| format!("{:.1}", search(&mut m, "stripe").0)).collect();
        println!("SAME {round} {}", v.join(" "));
    }
    for q in ["stripe", "subject 7", "a", "zzzz"] {
        let mut hits = 0;
        let v: Vec<f64> = (0..5).map(|_| { m.shared.borrow_mut().mailbox.touch(); let (e, h) = search(&mut m, q); hits = h; e }).collect();
        println!("FIRST n={n} {q:?} hits {hits} ms {}", med(v));
    }
    let s = m.shared.borrow();
    let mb = &s.mailbox;
    let mut parts: Vec<(&str, Vec<f64>)> = vec![];
    let mut note = |name: &'static str, e: f64| match parts.iter_mut().find(|p| p.0 == name) { Some(p) => p.1.push(e), None => parts.push((name, vec![e])) };
    for _ in 0..5 {
        let q0 = "Stripe".to_string();
        let t = Instant::now(); for _ in &mb.threads { black_box(q0.to_lowercase()); } note("lower-case the query, each thread", ms(t));
        let q = "stripe";
        let t = Instant::now(); let c = mb.threads.iter().filter(|t| t.subject.to_lowercase().contains(q)).count(); note("subjects", ms(t)); black_box(c);
        let t = Instant::now(); let c = mb.threads.iter().flat_map(|t| &t.messages).filter(|k| mb.messages.get(k).is_some()).count(); note("find each message", ms(t)); black_box(c);
        let msgs: Vec<_> = mb.threads.iter().flat_map(|t| &t.messages).filter_map(|k| mb.messages.get(k)).collect();
        let t = Instant::now(); let c = msgs.iter().filter(|m| m.from.email.to_lowercase().contains(q) || m.from.name.as_deref().is_some_and(|n| n.to_lowercase().contains(q))).count(); note("senders", ms(t)); black_box(c);
        let mut hit: Vec<_> = mb.threads.iter().filter(|t| t.messages.iter().filter_map(|k| mb.messages.get(k)).any(|m| has(&m.from.email, q))).collect();
        let t = Instant::now(); hit.sort_by(|a, b| b.last_date_ms.cmp(&a.last_date_ms).then(a.id.cmp(&b.id))); note("sort the hits", ms(t));
        // What compute_rows does for a search, less the unused facts and second match.
        let t = Instant::now();
        let mut hit: Vec<_> = mb.threads.iter().filter(|t| {
            let q = q0.to_lowercase();
            t.subject.to_lowercase().contains(&q) || t.messages.iter().filter_map(|k| mb.messages.get(k)).any(|m| m.from.email.to_lowercase().contains(&q) || m.from.name.as_deref().is_some_and(|n| n.to_lowercase().contains(&q)))
        }).collect();
        hit.sort_by(|a, b| b.last_date_ms.cmp(&a.last_date_ms).then(a.id.cmp(&b.id)));
        let rows: Vec<_> = hit.iter().map(|t| fini_app::state::mailbox::Row { thread: t.id.clone(), account: t.account_id.clone(), critical_band: false }).collect();
        note("TRIAL match once, no facts", ms(t));
        assert_eq!(rows, mb.rows(&View::Search(q0.clone()), &[]));
        let t = Instant::now(); let c = mb.threads.iter().filter(|t| has(&t.subject, q) || t.messages.iter().filter_map(|k| mb.messages.get(k)).any(|m| has(&m.from.email, q) || m.from.name.as_deref().is_some_and(|n| has(n, q)))).count(); note("TRIAL match without copies", ms(t)); black_box(c);
    }
    for (name, v) in parts { println!("PART n={n} {name}: {}", med(v)); }
}
