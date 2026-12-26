
/// Temporary: main-thread time of an idle window over 20,000 messages. Sync
/// polls each second and finds nothing; the UI loop passes four times.
#[gpui::test]
fn bench_idle_on_20k(cx: &mut TestAppContext) {
    let _alone = timing_exclusive();
    let mut world = World::with(&[("me", "ME"), ("dev", "DEV")], |i| i.account.screener_on = true);
    world.tick();
    let hub = world.hub();
    {
        let mut t = hub.triage.lock().unwrap();
        for a in ["me", "dev"] {
            for s in 0..1500 {
                t.screener.account_mut(&AccountId::new(a)).screened_in.insert(SenderKey::Address(format!("sender{s}@mail.example")));
            }
        }
        for i in 0..20_000usize {
            let mut m = fini_core::Message::fixture(&format!("m{i}"), &format!("t{}", i / 2), ["me", "dev"][(i / 2) % 2]);
            let s = if i % 200 < 2 { 1500 + (i / 200) % 100 } else { (i / 2) % 1500 };
            m.from = fini_core::Address::new(Some(&format!("Sender {s}")), &format!("sender{s}@mail.example"));
            m.date_ms = T0 as i64 - i as i64 * 60_000;
            t.ingest(fini_rules::MailItem::new(m), T0 as i64);
        }
    }
    let (view, vcx) = window(cx, &hub);
    let shared = view.update(vcx, |v, _| v.model.shared.clone());
    let mut ui = idle_loop(&hub, &shared);
    for _ in 0..3 {
        world.tick();
        gpui::TestAppContext::update(vcx, |cx| ui(cx));
        vcx.run_until_parked();
    }
    let seconds: usize = std::env::var("IDLE_SECONDS").unwrap().parse().unwrap();
    for _ in 0..seconds {
        world.tick();
        let (mut wall, mut cpu, mut worst) = (0, 0, 0);
        for _ in 0..4 {
            let (t0, c0) = (Instant::now(), cpu_us());
            gpui::TestAppContext::update(vcx, |cx| ui(cx));
            vcx.run_until_parked();
            let w = t0.elapsed().as_micros();
            wall += w;
            worst = worst.max(w);
            cpu += cpu_us() - c0;
        }
        eprintln!("IDLE {wall} {cpu} {worst}");
    }
    integration::runtime::uninstall();
}
