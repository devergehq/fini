
/// Temporary: a Done in a real window over 20,000 messages, part by part.
#[gpui::test]
fn bench_done_on_20k(cx: &mut TestAppContext) {
    let _alone = timing_exclusive();
    let world = World::with(&[("me", "ME"), ("dev", "DEV")], |i| i.account.screener_on = true);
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
            // One thread in a hundred is from a stranger and waits in the Screener.
            let s = if i % 200 < 2 { 1500 + (i / 200) % 100 } else { (i / 2) % 1500 };
            m.from = fini_core::Address::new(Some(&format!("Sender {s}")), &format!("sender{s}@mail.example"));
            m.date_ms = T0 as i64 - i as i64 * 60_000;
            t.ingest(fini_rules::MailItem::new(m), T0 as i64);
        }
    }
    let (view, vcx) = window(cx, &hub);
    let shared = view.update(vcx, |v, _| v.model.shared.clone());
    let us = |t: Instant| t.elapsed().as_micros();
    for _ in 0..25 {
        let rows = view.update(vcx, |v, _| {
            v.model.cursor = 3;
            v.model.rows().len()
        });
        let seen = hub.generation();
        eprintln!("B-START");
        let t0 = Instant::now();
        view.update(vcx, |v, cx| {
            v.model.run("fini.done");
            cx.notify();
        });
        let action = us(t0);
        eprintln!("B-FRAME");
        let t1 = Instant::now();
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        let frame = us(t1);
        eprintln!("B-DONE");
        assert_eq!(view.update(vcx, |v, _| v.model.rows().len()), rows - 1, "the row left");
        // What the app does besides: the Dock badge's counts, in the same key
        // press, and the UI loop's own mirror within 250 ms.
        let t2 = Instant::now();
        std::hint::black_box(badge_inputs(&hub.triage.lock().unwrap()));
        let badge = us(t2);
        let t3 = Instant::now();
        assert_ne!(fini_app::integration::runtime::mirror_if_changed(&hub, &shared, seen), seen);
        let again = us(t3);
        let t4 = Instant::now();
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        let redraw = us(t4);
        // The wheel over the list, one notch.
        let t5 = Instant::now();
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(px(450.), px(500.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        let scroll = us(t5);
        eprintln!("B20K {action} {frame} {badge} {again} {redraw} {scroll}");
    }
    integration::runtime::uninstall();
}
