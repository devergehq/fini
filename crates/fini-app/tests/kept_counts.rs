//! The lists and numbers a window shows are worked out once per change of the
//! mail and kept. Over mailboxes and changes made by chance, two windows with
//! views and filters of their own draw what working everything out again from
//! nothing gives, and a frame without a change works nothing out.

use fini_app::integration::{self, engine::Hub, mirror::mirror, runtime::UiLoop};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, Row, View};
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::{Label, LabelDelta, Message, TriageAction};
use fini_triage::{AccountInfo, MessageKey, ThreadKey, Triage};
use gpui::{px, size, TestAppContext, VisualTestContext, WindowHandle};
use std::collections::{BTreeSet, HashSet};
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// How lists and numbers were worked out before any was kept: from the mail,
/// on every call.
mod from_nothing {
    use super::*;
    use fini_core::class::thread_view_class;
    use fini_core::mail::Thread;
    use fini_triage::{AccountFilter, SidebarCounts, View as TView};
    use std::collections::BTreeMap;

    fn passes(filter: &[AccountId], a: &AccountId) -> bool {
        filter.is_empty() || filter.contains(a)
    }

    fn belongs(mb: &Mailbox, view: &View, t: &Thread) -> bool {
        let msgs: Vec<&Message> = t.messages.iter().filter_map(|m| mb.messages.get(m)).collect();
        let class = thread_view_class(t.class_override, msgs.iter().copied(), |m| mb.unsorted.contains(&m.id));
        let labels: BTreeSet<Label> = msgs.iter().flat_map(|m| m.labels.iter().cloned()).collect();
        let has = |l: &Label| labels.contains(l);
        // In the inbox and in the Screener by the messages that count: one in
        // Trash or Spam only if all are there (D249).
        let all_away = msgs.iter().all(|m| m.is_away());
        let counted = |l: &Label| msgs.iter().any(|m| (all_away || !m.is_away()) && m.labels.contains(l));
        let screener = counted(&Label::Screener);
        match view {
            View::Inbox | View::Important => class == Some(MailClass::Important) && !screener,
            View::Other => matches!(class, Some(MailClass::Notification | MailClass::Marketing)) && !screener,
            View::Notifications => class == Some(MailClass::Notification) && !screener,
            View::Marketing => class == Some(MailClass::Marketing) && !screener,
            View::Screener => screener && counted(&Label::Inbox),
            View::Starred => has(&Label::Starred),
            View::Muted => has(&Label::Muted),
            View::ScreenedOut => has(&Label::ScreenedOut),
            View::Snoozed => has(&Label::Snoozed),
            View::PossiblyCritical => mb.possibly_critical.contains(&t.id),
            View::Critical => class == Some(MailClass::Critical),
            View::Sent => has(&Label::Sent),
            View::Drafts => has(&Label::Draft),
            View::AllMail => true,
            View::Folder { account, folder } => {
                &t.account_id == account
                    && match folder.as_str() {
                        "Sent" => has(&Label::Sent),
                        "Drafts" => has(&Label::Draft),
                        "All Mail" => true,
                        "Spam" => has(&Label::Spam),
                        "Trash" => has(&Label::Trash),
                        other => has(&Label::User(other.to_string())),
                    }
            }
            _ => unreachable!("not in VIEWS"),
        }
    }

    pub fn rows(mb: &Mailbox, view: &View, filter: &[AccountId]) -> Vec<Row> {
        let mut threads: Vec<&Thread> = mb.threads.iter().filter(|t| passes(filter, &t.account_id)).collect();
        threads.sort_by(|a, b| b.last_date_ms.cmp(&a.last_date_ms).then(a.id.cmp(&b.id)));
        let row = |t: &Thread, critical_band| Row { thread: t.id.clone(), account: t.account_id.clone(), critical_band };
        let critical = |t: &Thread| thread_view_class(t.class_override, t.messages.iter().filter_map(|m| mb.messages.get(m)), |m| mb.unsorted.contains(&m.id)) == Some(MailClass::Critical);
        let mut out = vec![];
        if view.is_inbox_view() {
            out.extend(threads.iter().filter(|t| critical(t)).map(|t| row(t, true)));
        }
        out.extend(threads.iter().filter(|t| belongs(mb, view, t)).map(|t| row(t, false)));
        out
    }

    pub fn count(mb: &Mailbox, view: &View, filter: &[AccountId]) -> usize {
        rows(mb, view, filter).iter().filter(|r| !r.critical_band).count()
    }

    pub fn unread_in(mb: &Mailbox, view: &View, filter: &[AccountId]) -> usize {
        rows(mb, view, filter).iter().filter(|r| !r.critical_band && mb.is_unread(&r.thread)).count()
    }

    /// What the window lists: `rows`, cut by the Unread filter.
    pub fn list(m: &WindowModel) -> Vec<Row> {
        let s = m.shared.borrow();
        let keep = m.focused_thread();
        let mut rows = rows(&s.mailbox, &m.view, &m.filter);
        if m.unread_only && m.view.has_read_filter() {
            rows.retain(|r| r.critical_band || s.mailbox.is_unread(&r.thread) || Some(&r.thread) == keep.as_ref());
        }
        rows
    }

    pub fn sidebar_counts(t: &Triage, filter: &[AccountId]) -> SidebarCounts {
        let filter = if filter.is_empty() { AccountFilter::All } else { AccountFilter::Only(filter.iter().cloned().collect()) };
        let ib = &t.inbox;
        let mut c = SidebarCounts { accounts: ib.accounts.keys().map(|a| (a.clone(), 0)).collect::<BTreeMap<_, _>>(), ..Default::default() };
        for v in fini_triage::counts::SIDEBAR_VIEWS {
            c.views.insert(v, 0);
        }
        let mut senders = BTreeSet::new();
        let lists: Vec<(TView, BTreeSet<ThreadKey>)> = fini_triage::counts::SIDEBAR_VIEWS.into_iter().map(|v| (v.clone(), ib.view_threads(&v, &filter).into_iter().collect())).collect();
        for k in ib.thread_keys() {
            let (class, unread) = (ib.thread_class(k), ib.is_unread(k));
            if unread && class.is_some() {
                *c.accounts.get_mut(&k.account).unwrap() += 1;
            }
            if !filter.allows(&k.account) {
                continue;
            }
            let screener = ib.in_screener(k);
            if screener {
                let mail = ib.meta_for_thread(k);
                let all_away = mail.iter().all(|(m, _)| m.is_away());
                senders.extend(mail.into_iter().filter(|(m, _)| m.in_inbox() && (all_away || !m.is_away())).map(|(_, meta)| (k.account.clone(), meta.sender_key.clone())));
                c.screener_possibly_critical += usize::from(ib.possibly_critical(k));
            }
            if !unread {
                continue;
            }
            c.critical += usize::from(class == Some(MailClass::Critical));
            for (v, n) in c.views.iter_mut() {
                *n += usize::from(match v {
                    TView::Snoozed => ib.any_label(k, &Label::Snoozed),
                    TView::Muted => ib.any_label(k, &Label::Muted),
                    v => lists.iter().any(|(l, keys)| l == v && keys.contains(k)),
                });
            }
        }
        c.screener_senders = senders.len();
        c
    }
}

struct Dice(u64);

impl Dice {
    fn to(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.to(all.len())].clone()
    }
}

const NOW: i64 = 1_800_000_000_000;

fn views(ids: &[AccountId]) -> Vec<View> {
    use View::*;
    let mut v = vec![Inbox, Important, Other, Notifications, Marketing, Screener, Starred, Muted, ScreenedOut, Snoozed, PossiblyCritical, Critical, Sent, Drafts, AllMail];
    for f in ["Sent", "Drafts", "All Mail", "Spam", "Trash", "Work"] {
        v.push(Folder { account: ids[0].clone(), folder: f.into() });
    }
    v
}

fn info(id: &str, screener: bool) -> AccountInfo {
    let mut a = Account::new(AccountId::new(id), format!("{id}@fini.example"), ProviderKind::Gmail, Ownership::Mine);
    a.display_name = format!("Name {id}");
    a.screener_on = screener;
    AccountInfo::new(a, &format!("Name {id}"), "account.1")
}

/// The labels VoiceOver reads in what the window drew last.
fn labels(json: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                out.extend(["label", "value"].iter().filter_map(|k| m.get(*k)?.as_str()).map(String::from));
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    walk(&serde_json::from_str(json).unwrap(), &mut out);
    out
}

struct App<'a> {
    hub: Arc<Hub>,
    shared: SharedRef,
    windows: [WindowHandle<MainView>; 2],
    vcx: &'a mut VisualTestContext,
    ui: UiLoop,
}

impl<'a> App<'a> {
    fn new(cx: &'a mut TestAppContext, hub: Arc<Hub>) -> App<'a> {
        integration::install(hub.clone());
        let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Mailbox::default(), Keymap::defaults(Platform::Mac, Preset::Fini))));
        mirror(&hub, &mut shared.borrow_mut().mailbox);
        let s = shared.clone();
        cx.update(|cx| fini_app::app::init(cx, s));
        let s = shared.clone();
        let (_, vcx) = cx.add_window_view(move |w, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, w, cx));
        vcx.simulate_resize(size(px(1300.), px(900.)));
        let first = vcx.update(|w, _| w.window_handle().downcast::<MainView>().unwrap());
        let s = shared.clone();
        let second = vcx.add_window(move |w, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, w, cx));
        VisualTestContext::from_window(second.into(), vcx).simulate_resize(size(px(1300.), px(900.)));
        let ui = UiLoop::new(hub.clone(), shared.clone());
        let mut app = App { hub, shared, windows: [first, second], vcx, ui };
        for i in 0..2 {
            VisualTestContext::from_window(app.windows[i].into(), app.vcx).simulate_accessibility_activation();
        }
        // The first is the active one: the menu bar follows it (REQ-MNU-08).
        app.with(0, |_, w, _| w.activate_window());
        app.settle();
        assert!(TestAppContext::update(app.vcx, |cx| cx.global::<fini_app::app::FiniGlobal>().last_menus.is_some()), "the menu bar is built");
        app
    }

    fn with<R>(&mut self, i: usize, f: impl FnOnce(&mut MainView, &mut gpui::Window, &mut gpui::Context<MainView>) -> R) -> R {
        self.windows[i].update(self.vcx, f).unwrap()
    }

    /// The app's own loop, until it has nothing to do.
    fn settle(&mut self) {
        for _ in 0..20 {
            self.vcx.run_until_parked();
            let ui = &mut self.ui;
            let asked = TestAppContext::update(self.vcx, |cx| ui.pass(cx, 0));
            self.vcx.run_until_parked();
            if !asked {
                return;
            }
        }
        panic!("the loop never settles");
    }

    fn worked(&self) -> (usize, usize) {
        (self.shared.borrow().mailbox.times_worked(), self.hub.triage.lock().unwrap().inbox.times_counted())
    }

    /// What both windows drew is what the mail gives now.
    fn check(&mut self, ids: &[AccountId], at: &str, drawn_above_zero: &mut [usize; 2]) {
        for i in 0..2 {
            let json = self.with(i, |_, w, _| w.debug_a11y_tree_json()).expect("a11y tree");
            let drawn = labels(&json);
            let hub = self.hub.clone();
            self.with(i, |v, _, _| {
                let m = &v.model;
                let at = format!("{at}, window {i} on {:?} of {:?}, unread only {}", m.view, m.filter, m.unread_only);
                let has = |l: String| assert!(drawn.contains(&l), "{at}: {l:?} is not in {drawn:?}");
                let want = from_nothing::list(m);
                assert_eq!(*m.list(), want, "{at}: the list");
                let s = m.shared.borrow();
                let mb = &s.mailbox;
                if !want.is_empty() {
                    has(format!("{} threads", want.len()));
                }
                if m.view.has_read_filter() {
                    has(match from_nothing::unread_in(mb, &m.view, &m.filter) {
                        0 => "Unread".into(),
                        n => format!("Unread, {n}"),
                    });
                }
                let c = from_nothing::sidebar_counts(&hub.triage.lock().unwrap(), &m.filter);
                use fini_triage::View as T;
                for (name, n) in [("Important", c.view(&T::Important)), ("Other", c.view(&T::Other)), ("Starred", c.view(&T::Starred)), ("Muted", c.view(&T::Muted))] {
                    drawn_above_zero[i] += usize::from(n > 0);
                    has(if n == 0 { name.into() } else { format!("{name}, {n} unread") });
                }
                has(if c.screener_senders == 0 { "Screener".into() } else { format!("Screener, {} waiting", c.screener_senders) });
                for (a, n) in &c.accounts {
                    has(if *n == 0 { format!("Name {a}") } else { format!("Name {a}, {n} unread") });
                }
                has(match c.accounts.values().sum::<usize>() {
                    0 => "All accounts".into(),
                    n => format!("All accounts, {n} unread"),
                });
                assert_eq!(m.sidebar_critical(), c.critical, "{at}: critical");
                // Not in the tree: the footer.
                assert_eq!(v.footer_counts(), format!("{} important · {} other", from_nothing::count(mb, &View::Important, &m.filter), from_nothing::count(mb, &View::Other, &m.filter)), "{at}");
            });
        }
        // Every view there is, also the ones no window is on.
        let s = self.shared.borrow();
        for f in [vec![], vec![ids[0].clone()], ids.to_vec()] {
            for v in views(ids) {
                assert_eq!(s.mailbox.rows(&v, &f), from_nothing::rows(&s.mailbox, &v, &f), "{at}: rows of {v:?} for {f:?}");
                assert_eq!(s.mailbox.count(&v, &f), from_nothing::count(&s.mailbox, &v, &f), "{at}: count of {v:?} for {f:?}");
                assert_eq!(s.mailbox.unread_in(&v, &f), from_nothing::unread_in(&s.mailbox, &v, &f), "{at}: unread in {v:?} for {f:?}");
            }
        }
    }
}

const LABELS: [Label; 11] = [
    Label::Inbox, Label::Unread, Label::Starred, Label::Draft, Label::Sent, Label::Screener, Label::Muted, Label::Trash, Label::Spam, Label::ScreenedOut, Label::Snoozed,
];
const CLASSES: [MailClass; 6] = [MailClass::Critical, MailClass::Important, MailClass::Important, MailClass::Notification, MailClass::Notification, MailClass::Marketing];

#[gpui::test]
fn two_windows_draw_what_the_mail_gives_after_every_change(cx: &mut TestAppContext) {
    let (mut kinds, mut above_zero) = (HashSet::new(), [0; 2]);
    for seed in 1..=5u64 {
        let mut d = Dice(seed * 0x9E37_79B9);
        let hub = Hub::new(Triage::with_defaults());
        let mut ids: Vec<AccountId> = vec![];
        let mut n = 0;
        let mut now = NOW;
        for i in 0..3 {
            let a = info(&format!("a{i}"), d.to(2) == 0);
            ids.push(a.account.id.clone());
            hub.triage.lock().unwrap().add_account(a);
        }
        let mail = |t: &mut Triage, d: &mut Dice, a: &AccountId, n: &mut usize| {
            // Threads belong to one account; few dates, so many are equal.
            let mut m = Message::fixture(&format!("m{n}"), &format!("{a}-t{}", d.to(30)), a.as_str());
            *n += 1;
            m.from = fini_core::Address::new(Some("Sender"), &format!("s{}@mail.example", d.to(6)));
            m.date_ms = NOW - d.to(4) as i64 * 60_000;
            let k = MessageKey { account: a.clone(), message: m.id.clone() };
            t.ingest(fini_rules::MailItem::new(m), NOW);
            let mut add: BTreeSet<Label> = (0..d.to(3)).map(|_| d.of(&LABELS)).collect();
            add.insert(Label::Class(d.of(&CLASSES)));
            let old = CLASSES.iter().cloned().map(Label::Class).filter(|l| !add.contains(l)).collect();
            t.inbox.apply_delta(a, &LabelDelta { message: k.message, add, remove: old });
        };
        for _ in 0..40 {
            let a = d.of(&ids);
            mail(&mut hub.triage.lock().unwrap(), &mut d, &a, &mut n);
        }
        let mut app = App::new(cx, hub.clone());
        let compose = fini_app::compose::engine(&app.shared);
        for step in 0..60 {
            let a = d.of(&ids);
            let i = d.to(2);
            let thread = {
                let t = hub.triage.lock().unwrap();
                let all: Vec<ThreadKey> = t.inbox.thread_keys().cloned().collect();
                d.of(&all)
            };
            let kind = d.to(18);
            match kind {
                0 | 1 => mail(&mut hub.triage.lock().unwrap(), &mut d, &a, &mut n),
                2 => {
                    let delta = LabelDelta { message: MessageId::new(format!("m{}", d.to(n))), add: [d.of(&LABELS)].into(), remove: [d.of(&LABELS)].into() };
                    ids.iter().for_each(|a| hub.triage.lock().unwrap().inbox.apply_delta(a, &delta));
                }
                3 => hub.triage.lock().unwrap().inbox.thread_mut(&thread).unwrap().class_override = d.of(&[None, Some(MailClass::Critical), Some(MailClass::Marketing)]),
                4 => {
                    let mut t = hub.triage.lock().unwrap();
                    let k = t.inbox.messages().nth(d.to(n)).map(|(k, _)| k.clone());
                    if let Some(hits) = k.and_then(|k| t.inbox.markers_mut(&k)) {
                        match hits.is_empty() {
                            true => hits.push(fini_rules::KeywordHit { keyword: "contract".into(), matched_in: fini_rules::keywords::MatchedIn::Subject }),
                            false => hits.clear(),
                        }
                    }
                }
                5 => {
                    hub.triage.lock().unwrap().act(TriageAction::Snooze { until_ms: now + 1_000 }, std::slice::from_ref(&thread), now);
                }
                6 => {
                    now += 60_000;
                    hub.triage.lock().unwrap().wake_snoozed(now);
                }
                // An account goes, and another comes.
                7 if ids.len() > 1 => {
                    let gone = ids.remove(d.to(ids.len()));
                    hub.removed.lock().unwrap().insert(gone.clone());
                    hub.triage.lock().unwrap().remove_account(&gone);
                    for w in 0..2 {
                        app.with(w, |v, _, cx| {
                            v.model.filter.retain(|f| *f != gone);
                            cx.notify();
                        });
                    }
                }
                8 if ids.len() < 5 => {
                    let new = info(&format!("b{step}"), false);
                    ids.push(new.account.id.clone());
                    hub.triage.lock().unwrap().add_account(new);
                }
                9 => {
                    let mut order: Vec<_> = ids.iter().map(|a| (a.clone(), 1 + d.to(6) as u8)).collect();
                    order.rotate_left(d.to(ids.len()));
                    *hub.account_order.lock().unwrap() = order;
                }
                // Draft markers, from compose.
                10 => {
                    let mut eng = compose.borrow_mut();
                    if eng.known_drafts.pop().is_none() {
                        eng.known_drafts.push(fini_app::compose::engine::KnownDraft {
                            account: thread.account.clone(),
                            draft: "elsewhere".into(),
                            message: "elsewhere-m".into(),
                            thread: Some(thread.thread.to_string()),
                        });
                    }
                }
                // Settings, and the next day.
                11 => app.shared.borrow_mut().settings.general.badge = d.of(&["all_inbox", "critical"]).into(),
                12 => app.shared.borrow_mut().now_ms += 86_400_000,
                // What the user does in one of the windows.
                13 => {
                    let view = d.of(&views(&ids)[..15]);
                    app.with(i, |v, _, cx| {
                        v.model.go(view);
                        cx.notify();
                    });
                }
                14 => {
                    let f = d.of(&[vec![], vec![a.clone()], ids.clone()]);
                    app.with(i, |v, _, cx| {
                        v.model.filter = f;
                        cx.notify();
                    });
                }
                15 => app.with(i, |v, _, cx| {
                    let on = !v.model.unread_only;
                    v.model.set_unread_only(on);
                    cx.notify();
                }),
                _ => {
                    let c = d.of(&["fini.done", "fini.star", "fini.toggle_read", "fini.undo", "fini.next"]);
                    app.with(i, |v, _, cx| {
                        v.model.run(c);
                        cx.notify();
                    });
                }
            }
            kinds.insert(kind);
            app.settle();
            let at = format!("seed {seed}, step {step}, change {kind}");
            app.check(&ids, &at, &mut above_zero);

            // Drawn again with nothing changed: every number is still there.
            let frames = |app: &mut App| [app.with(0, |v, _, _| v.frames), app.with(1, |v, _, _| v.frames)];
            let (worked, drawn) = (app.worked(), frames(&mut app));
            for w in 0..2 {
                app.with(w, |v, _, cx| {
                    v.model.menu_state(); // what the menu bar is built from
                    cx.notify();
                });
                app.vcx.run_until_parked();
            }
            assert_eq!(frames(&mut app), drawn.map(|n| n + 1), "{at}: one more frame each");
            assert_eq!(app.worked(), worked, "{at}: a frame without a change works nothing out");
        }
        for w in app.windows {
            w.update(app.vcx, |_, w, _| w.remove_window()).unwrap();
        }
        app.vcx.run_until_parked();
        integration::runtime::uninstall();
    }
    assert_eq!(kinds.len(), 18, "every kind of change was made: {kinds:?}");
    assert!(above_zero.iter().all(|n| *n > 300), "both windows drew numbers, not only zeros: {above_zero:?}");
}

/// A write that nobody announces still counts as a change.
#[test]
fn a_write_to_the_mail_is_noticed_by_itself() {
    let hub = Hub::new(Triage::with_defaults());
    {
        let mut t = hub.triage.lock().unwrap();
        t.add_account(info("a", false));
        for i in 0..3 {
            t.ingest(fini_rules::MailItem::new(Message::fixture(&format!("m{i}"), &format!("t{i}"), "a")), NOW);
        }
    }
    let mut mb = Mailbox::default();
    mirror(&hub, &mut mb);
    let all = |mb: &Mailbox| (mb.count(&View::AllMail, &[]), mb.unread_in(&View::AllMail, &[]), mb.count(&View::PossiblyCritical, &[]), mb.count(&View::Allowed, &[]));
    assert_eq!(all(&mb), (3, 3, 0, 0));
    mb.messages.get_mut(&MessageId::new("m0")).unwrap().labels.clear();
    assert_eq!(all(&mb), (3, 2, 0, 0), "a message");
    mb.threads.pop();
    assert_eq!(all(&mb), (2, 1, 0, 0), "a thread");
    mb.possibly_critical.insert(ThreadId::new("t1"));
    assert_eq!(all(&mb), (2, 1, 1, 0), "the possibly-critical set");
    mb.allowed.push(fini_triage::AllowedSender {
        account: AccountId::new("a"),
        key: fini_rules::SenderKey::Address("ana@studio.example".into()),
        name: None,
        lane: None,
        decided: true,
    });
    assert_eq!(all(&mb), (2, 1, 1, 1), "the allowed senders");
}

/// Under the Unread filter the thread under the cursor stays though it is
/// read, and leaves when the cursor does, with no change to the mail.
#[test]
fn the_unread_filter_follows_the_cursor_over_read_threads() {
    let hub = Hub::new(Triage::with_defaults());
    {
        let mut t = hub.triage.lock().unwrap();
        t.add_account(info("a", false));
        for i in 0..3 {
            t.ingest(fini_rules::MailItem::new(Message::fixture(&format!("m{i}"), &format!("t{i}"), "a")), NOW);
            let label = |l: Label| [l].into();
            let (add, remove) = if i == 2 { (label(Label::Unread), BTreeSet::new()) } else { (BTreeSet::new(), label(Label::Unread)) };
            t.inbox.apply_delta(&AccountId::new("a"), &LabelDelta { message: MessageId::new(format!("m{i}")), add, remove });
        }
    }
    let mut mb = Mailbox::default();
    mirror(&hub, &mut mb);
    let shown = |at: Option<&str>| {
        let at = at.map(ThreadId::new);
        mb.unread_rows(&View::AllMail, &[], at.as_ref()).iter().map(|r| r.thread.to_string()).collect::<BTreeSet<_>>()
    };
    let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(shown(Some("t0")), set(&["t0", "t2"]));
    assert_eq!(shown(Some("t1")), set(&["t1", "t2"]));
    assert_eq!(shown(Some("t2")), set(&["t2"]));
    assert_eq!(shown(None), set(&["t2"]));
}

/// The sidebar counts the hub's mail and the list the window's copy of it.
/// Whichever of them changes, and though nobody announces it, they differ for
/// no longer than one pass of the app's loop.
#[gpui::test]
fn one_pass_brings_the_list_and_the_sidebar_together(cx: &mut TestAppContext) {
    let hub = Hub::new(Triage::with_defaults());
    let a = AccountId::new("a");
    let unread = |i: usize, on: bool| {
        let (add, remove) = if on { ([Label::Unread].into(), BTreeSet::new()) } else { (BTreeSet::new(), [Label::Unread].into()) };
        LabelDelta { message: MessageId::new(format!("m{i}")), add, remove }
    };
    {
        let mut t = hub.triage.lock().unwrap();
        t.add_account(info("a", false));
        for i in 0..4 {
            let mut m = Message::fixture(&format!("m{i}"), &format!("t{i}"), "a");
            m.date_ms = NOW - i as i64 * 60_000;
            t.ingest(fini_rules::MailItem::new(m), NOW);
            t.inbox.thread_mut(&ThreadKey { account: a.clone(), thread: ThreadId::new(format!("t{i}")) }).unwrap().class_override = Some(MailClass::Important);
            t.inbox.apply_delta(&a, &unread(i, true));
        }
    }
    let mut app = App::new(cx, hub.clone());
    app.with(0, |v, _, cx| {
        v.model.go(View::Important);
        cx.notify();
    });
    app.settle();
    // The Important row of the sidebar and the Unread tab over that list.
    let numbers = |app: &mut App, passes: usize| {
        for _ in 0..passes {
            let ui = &mut app.ui;
            TestAppContext::update(app.vcx, |cx| ui.pass(cx, 0));
        }
        app.with(0, |_, _, cx| cx.notify());
        app.vcx.run_until_parked();
        let drawn = labels(&app.with(0, |_, w, _| w.debug_a11y_tree_json()).unwrap());
        let of = |start: &str| drawn.iter().find_map(|l| l.strip_prefix(start)?.split(' ').next()?.parse::<usize>().ok()).unwrap_or(0);
        (of("Important, "), of("Unread, "))
    };
    // Opening the first conversation marked it read.
    assert_eq!(numbers(&mut app, 0), (3, 3));

    hub.triage.lock().unwrap().inbox.apply_delta(&a, &unread(2, false));
    assert_eq!(numbers(&mut app, 0), (2, 3), "sync wrote to the hub: until the next pass the sidebar is ahead");
    assert_eq!(numbers(&mut app, 1), (2, 2), "one pass later they agree");

    app.shared.borrow_mut().mailbox.messages.get_mut(&MessageId::new("m3")).unwrap().labels.clear();
    assert_eq!(numbers(&mut app, 0), (2, 1), "something wrote to the window's copy only");
    assert_eq!(numbers(&mut app, 1), (2, 2), "one pass later it is the hub's again");
}

/// What the user does in an open window takes only the threads it touches,
/// also while a reply waits as a draft.
#[gpui::test]
fn a_command_takes_only_the_threads_it_changes(cx: &mut TestAppContext) {
    let hub = Hub::new(Triage::with_defaults());
    {
        let mut t = hub.triage.lock().unwrap();
        t.add_account(info("a", false));
        for i in 0..40 {
            let mut m = Message::fixture(&format!("m{i}"), &format!("t{i}"), "a");
            m.date_ms = NOW - i as i64 * 60_000;
            t.ingest(fini_rules::MailItem::new(m), NOW);
        }
    }
    let mut app = App::new(cx, hub.clone());
    app.with(0, |v, _, cx| {
        v.model.go(View::AllMail);
        cx.notify();
    });
    app.settle();
    for reply in [false, true] {
        if reply {
            let draft = fini_app::compose::engine::KnownDraft {
                account: AccountId::new("a"),
                draft: "d".into(),
                message: "dm".into(),
                thread: Some("t5".into()),
            };
            fini_app::compose::engine(&app.shared).borrow_mut().known_drafts.push(draft);
            app.settle();
            let s = app.shared.borrow();
            assert_eq!(s.mailbox.messages.values().filter(|m| m.labels.contains(&Label::Draft)).count(), 1, "the reply's marker is on");
        }
        for command in ["fini.star", "fini.done", "fini.undo"] {
            app.with(1, |v, _, cx| {
                v.model.go(View::AllMail);
                v.model.cursor = 20;
                v.model.run(command);
                cx.notify();
            });
            let taken = app.shared.borrow().mailbox.threads_taken();
            assert_eq!(taken, 1, "{command}, a reply waits: {reply}");
            app.settle();
            assert!(app.shared.borrow().mailbox.threads_taken() <= 1, "{command}: nor does the app's loop take more");
        }
    }
    integration::runtime::uninstall();
}

/// A mailbox of `n` threads, newest first `t0`, `t1`, …, all Important; those
/// `unread` says are unread.
fn important_mail(n: usize, unread: impl Fn(usize) -> bool) -> Arc<Hub> {
    let hub = Hub::new(Triage::with_defaults());
    hub.triage.lock().unwrap().add_account(info("a", false));
    for i in 0..n {
        important(&hub, &format!("t{i}"), NOW - i as i64 * 60_000, unread(i));
    }
    hub
}

fn important(hub: &Hub, thread: &str, date_ms: i64, unread: bool) {
    let mut m = Message::fixture(&format!("m-{thread}"), thread, "a");
    m.date_ms = date_ms;
    let mut t = hub.triage.lock().unwrap();
    t.ingest(fini_rules::MailItem::new(m), NOW);
    let mut add: BTreeSet<Label> = [Label::Inbox, Label::Class(MailClass::Important)].into();
    let mut remove: BTreeSet<Label> = CLASSES.iter().cloned().map(Label::Class).filter(|l| !add.contains(l)).collect();
    if unread { &mut add } else { &mut remove }.insert(Label::Unread);
    t.inbox.apply_delta(&AccountId::new("a"), &LabelDelta { message: MessageId::new(format!("m-{thread}")), add, remove });
}

/// While rows move, the cursor and the selection stay with their threads: when
/// mail comes in above, when the other window is done with a thread above or
/// below, and when that is undone.
#[gpui::test]
fn the_cursor_and_the_selection_hold_on_to_their_threads(cx: &mut TestAppContext) {
    let hub = important_mail(12, |_| false);
    let mut app = App::new(cx, hub.clone());
    for w in 0..2 {
        app.with(w, |v, _, cx| {
            v.model.go(View::Important);
            cx.notify();
        });
    }
    app.with(0, |v, _, cx| {
        v.model.put_cursor(6);
        v.model.selection = ["t4", "t8"].map(ThreadId::new).into();
        cx.notify();
    });
    app.settle();
    let mut holds = |app: &mut App, at: &str, row: usize, len: usize| {
        app.settle();
        app.with(0, |v, _, _| {
            let m = &mut v.model;
            assert_eq!(m.focused_thread(), Some(ThreadId::new("t6")), "{at}: the thread under the cursor");
            assert_eq!((m.list().iter().position(|r| r.thread.as_str() == "t6"), m.list().len()), (Some(row), len), "{at}: its row moved");
            assert_eq!(m.selection, ["t4", "t8"].map(ThreadId::new).into(), "{at}: the selection");
            assert_eq!(m.targets().iter().map(|t| t.as_str()).collect::<Vec<_>>(), ["t4", "t8"], "{at}: what a key acts on");
        });
    };
    holds(&mut app, "at first", 6, 12);
    important(&hub, "new", NOW + 60_000, true);
    holds(&mut app, "new mail above", 7, 13);
    let done = |app: &mut App, thread: &str| {
        app.with(1, |v, _, cx| {
            let at = v.model.list().iter().position(|r| r.thread.as_str() == thread).unwrap();
            v.model.put_cursor(at);
            v.model.run("fini.done");
            cx.notify();
        })
    };
    done(&mut app, "t2");
    holds(&mut app, "a Done above", 6, 12);
    done(&mut app, "t9");
    holds(&mut app, "a Done below", 6, 11);
    let undo = |app: &mut App| app.with(1, |v, _, cx| {
        v.model.run("fini.undo");
        cx.notify();
    });
    undo(&mut app);
    holds(&mut app, "the Done below undone", 6, 12);
    undo(&mut app);
    holds(&mut app, "the Done above undone", 7, 13);
    // An older thread gets an answer: it moves over the cursor.
    important(&hub, "t10", NOW + 120_000, true);
    holds(&mut app, "a thread moves above", 8, 13);
    close(app);
}

fn close(app: App) {
    for w in app.windows {
        w.update(app.vcx, |_, w, _| w.remove_window()).unwrap();
    }
    app.vcx.run_until_parked();
    integration::runtime::uninstall();
}

/// The lists of two windows are put right from the threads that changed, not
/// from all the mail: for a Done, for the unread thread it lands on, which is
/// marked read, and for new mail.
#[gpui::test]
fn a_change_looks_only_at_its_own_threads_for_the_lists(cx: &mut TestAppContext) {
    let hub = important_mail(60, |i| i % 2 == 0);
    let mut app = App::new(cx, hub.clone());
    for (w, view) in [View::Important, View::AllMail].into_iter().enumerate() {
        app.with(w, |v, _, cx| {
            v.model.go(view);
            cx.notify();
        });
    }
    app.settle();
    let looked = |app: &App| app.shared.borrow().mailbox.threads_looked_at();
    let mut last = looked(&app);
    let mut since = |app: &mut App| {
        app.settle();
        let now = looked(app);
        now - std::mem::replace(&mut last, now)
    };
    assert_eq!(since(&mut app), 0, "nothing changed");
    let run = |app: &mut App, c: &str| app.with(0, |v, _, cx| {
        v.model.run(c);
        cx.notify();
    });
    // The cursor is on t0, just marked read; t1 is read, t2 is not.
    run(&mut app, "fini.done");
    let n = since(&mut app);
    assert!((1..=2).contains(&n), "a Done that lands on a read thread: {n}");
    run(&mut app, "fini.done");
    let n = since(&mut app);
    assert!((2..=4).contains(&n), "a Done that lands on an unread thread: {n}");
    run(&mut app, "fini.next");
    assert_eq!(since(&mut app), 0, "a step onto a read thread");
    run(&mut app, "fini.next");
    let n = since(&mut app);
    assert!((1..=2).contains(&n), "a step onto an unread thread: {n}");
    important(&hub, "new", NOW + 60_000, true);
    let n = since(&mut app);
    assert!((1..=2).contains(&n), "new mail: {n}");
    important(&hub, "t40", NOW + 120_000, true);
    let n = since(&mut app);
    assert!((1..=2).contains(&n), "an answer that brings an old thread to the top: {n}");
    close(app);
}
