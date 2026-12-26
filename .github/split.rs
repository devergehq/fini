
/// Temporary: the parts of a full mirror, and a trial of one that shares messages.
#[gpui::test]
fn bench_mirror_split(_cx: &mut TestAppContext) {
    use fini_core::mail::Thread;
    use fini_core::ids::ThreadId;
    use fini_core::Message;
    use fini_triage::{MessageKey, ThreadKey};
    use std::hint::black_box;
    let _alone = timing_exclusive();
    let n: usize = std::env::var("MAILS").unwrap().parse().unwrap();
    let world = World::with(&[("me", "ME"), ("dev", "DEV")], |i| i.account.screener_on = true);
    let hub = world.hub();
    {
        let mut t = hub.triage.lock().unwrap();
        for a in ["me", "dev"] {
            for s in 0..1500 {
                t.screener.account_mut(&AccountId::new(a)).screened_in.insert(SenderKey::Address(format!("sender{s}@mail.example")));
            }
        }
        for i in 0..n {
            let mut m = Message::fixture(&format!("m{i}"), &format!("t{}", i / 2), ["me", "dev"][(i / 2) % 2]);
            let s = if i % 200 < 2 { 1500 + (i / 200) % 100 } else { (i / 2) % 1500 };
            m.from = fini_core::Address::new(Some(&format!("Sender {s}")), &format!("sender{s}@mail.example"));
            m.date_ms = T0 as i64 - i as i64 * 60_000;
            t.ingest(fini_rules::MailItem::new(m), T0 as i64);
        }
    }
    let mut mb = Mailbox::default();
    mirror(&hub, &mut mb);
    let us = |t: Instant| t.elapsed().as_micros();
    let shared: HashMap<MessageKey, Arc<Message>> = hub.triage.lock().unwrap().inbox.messages().map(|(k, m)| (k.clone(), Arc::new(m.clone()))).collect();
    let mut trial: (Vec<Thread>, BTreeMap<MessageId, Arc<Message>>, BTreeSet<ThreadId>, BTreeMap<ThreadId, String>, HashMap<ThreadId, usize>) = Default::default();
    for _ in 0..25 {
        let t0 = Instant::now();
        mirror(&hub, &mut mb);
        let whole = us(t0);
        let t = hub.triage.lock().unwrap();
        let keys: Vec<ThreadKey> = t.inbox.thread_keys().cloned().collect();
        let t0 = Instant::now();
        let found: Vec<Vec<&Message>> = keys.iter().map(|k| t.inbox.thread_messages(k)).collect();
        let lookup = us(t0);
        let t0 = Instant::now();
        let copies: Vec<Message> = found.iter().flatten().map(|m| (*m).clone()).collect();
        let clone = us(t0);
        let t0 = Instant::now();
        let map: BTreeMap<MessageId, Message> = {
            let mut b = BTreeMap::new();
            for m in copies {
                b.insert(m.id.clone(), m);
            }
            b
        };
        let insert = us(t0);
        let t0 = Instant::now();
        drop(map);
        let dropped = us(t0);
        let t0 = Instant::now();
        let mut threads = Vec::new();
        for (k, msgs) in keys.iter().zip(&found) {
            let latest = msgs.iter().max_by_key(|m| m.date_ms).unwrap();
            let st = t.inbox.thread(k).unwrap();
            threads.push(Thread { id: k.thread.clone(), account_id: k.account.clone(), subject: latest.subject.clone(), messages: st.messages.clone(), class_override: st.class_override, last_date_ms: 0 });
        }
        let build = us(t0);
        let t0 = Instant::now();
        for k in &keys {
            black_box(t.inbox.sort_time(k));
        }
        let sort = us(t0);
        let t0 = Instant::now();
        for k in &keys {
            black_box(t.inbox.possibly_critical(k));
            let mut metas = t.inbox.meta_for_thread(k);
            metas.sort_by_key(|(m, _)| std::cmp::Reverse(m.date_ms));
            black_box(metas.iter().find_map(|(_, m)| fini_app::integration::mirror::row_tag(&m.classification)));
        }
        let chips = us(t0);
        let t0 = Instant::now();
        let index: HashMap<ThreadId, usize> = threads.iter().enumerate().map(|(i, t)| (t.id.clone(), i)).collect();
        let index_us = us(t0);
        black_box((&index, &threads));
        drop((index, threads));
        // The trial: messages shared, one key reused, one pass. The old copy is dropped in it.
        let t0 = Instant::now();
        {
            let (threads, messages, critical, tags, index) = &mut trial;
            threads.clear();
            critical.clear();
            tags.clear();
            index.clear();
            let mut all = Vec::with_capacity(n);
            let mut key = MessageKey { account: AccountId::new(""), message: MessageId::new("") };
            for k in t.inbox.thread_keys() {
                let st = t.inbox.thread(k).unwrap();
                key.account.0.clone_from(&k.account.0);
                let (mut latest, mut chip, mut crit): (Option<&Arc<Message>>, Option<(i64, &'static str)>, bool) = (None, None, false);
                for id in &st.messages {
                    key.message.0.clone_from(&id.0);
                    let Some(m) = shared.get(&key) else { continue };
                    if latest.is_none_or(|l| m.date_ms >= l.date_ms) {
                        latest = Some(m);
                    }
                    if let Some(meta) = t.inbox.meta(&key) {
                        crit |= !meta.possibly_critical.is_empty();
                        if chip.is_none_or(|c| m.date_ms > c.0) {
                            chip = fini_app::integration::mirror::row_tag(&meta.classification).map(|x| (m.date_ms, x)).or(chip);
                        }
                    }
                    all.push((id.clone(), m.clone()));
                }
                let latest = latest.unwrap();
                index.insert(k.thread.clone(), threads.len());
                threads.push(Thread { id: k.thread.clone(), account_id: k.account.clone(), subject: latest.subject.clone(), messages: st.messages.clone(), class_override: st.class_override, last_date_ms: st.resurfaced_ms.unwrap_or(latest.date_ms) });
                if crit {
                    critical.insert(k.thread.clone());
                }
                if let Some((_, c)) = chip {
                    tags.insert(k.thread.clone(), c.to_string());
                }
            }
            *messages = all.into_iter().collect();
        }
        let sharing = us(t0);
        eprintln!("SPLIT {whole} {lookup} {clone} {insert} {dropped} {build} {sort} {chips} {index_us} {sharing}");
    }
    integration::runtime::uninstall();
}
