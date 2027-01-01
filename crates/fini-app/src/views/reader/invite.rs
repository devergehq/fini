//! Drawing for invite cards and the calendar consent sheet (frames
//! "Reader — Invite Card States" and "Calendar — Google Consent"). What they
//! say and do is `crate::reader::invite`; this turns clicks into its calls.

use super::tx;
use crate::reader::invite::{self, Act, Button, Desk, Face, Facts, Look, Next, Sheet, Step, Tone, Want, Who};
use crate::reader::state::ReaderState;
use crate::theme::{AccentRole, Theme};
use crate::views::main::model::{SharedRef, WindowModel};
use crate::views::main::MainView;
use crate::views::probe::Probe;
use crate::views::question::{self, Question};
use accesskit::Role;
use fini_core::ids::AccountId;
use fini_mime::invite::{Answer, Invite, Person};
use gpui::prelude::*;
use gpui::{deferred, div, px, AnyElement, App, ClickEvent, Context, Hsla, Window};
use std::rc::Rc;
use std::time::Duration;

fn tone(t: &Theme, x: Tone) -> Hsla {
    match x {
        Tone::Accent => t.accent_hsla(AccentRole::Link),
        Tone::Warn => t.hsla("warning.text"),
        Tone::Danger => t.hsla("critical.text"),
        Tone::Ok => t.hsla("success.text"),
        Tone::Muted => t.hsla("text.secondary"),
    }
}

fn icon(name: &str, size: f32, c: Hsla) -> gpui::Svg {
    crate::icons::icon(name, size, c)
}

/// A button of the card or the sheet: 13/500 (12/500 in `small`), no border.
fn push(t: &Theme, id: String, b: &Button, small: bool) -> gpui::Stateful<gpui::Div> {
    let fg = if b.look == Look::Primary { t.hsla("accent.on") } else { t.hsla("text.primary") };
    let (size, line) = if small { (12., 15.) } else { (13., 16.) };
    // Yes, Maybe and No are 14 pt in from the edge; the longer ones 12.
    let pad = if small { 10. } else if matches!(b.act, Act::Answer(_)) { 14. } else { 12. };
    let sel = id.clone();
    // GPUI's border is outside the padding; the design strokes inside.
    let edge = if b.look == Look::Given { 1. } else { 0. };
    div()
        .id(gpui::ElementId::Name(id.clone().into()))
        .debug_selector(move || sel.clone())
        .role(Role::Button)
        .aria_label(b.label.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(pad - edge))
        .py(px(if small { 4. } else { 5. } - edge))
        .rounded(px(6.))
        .bg(if b.look == Look::Primary { t.accent_hsla(AccentRole::DefaultButton) } else { t.hsla("bg.row.hover") })
        .when(b.look == Look::Given, |d| d.border_1().border_color(t.accent_hsla(AccentRole::DefaultButton)))
        .cursor_pointer()
        .children(b.icon.map(|i| icon(i, 14., fg)))
        .child(tx(b.label.clone(), size, line, 500., fg, false).probe(format!("{id}-label")))
        .children(b.trail.map(|i| icon(i, 12., t.hsla("text.secondary"))))
}

/// One invite's card. `id` names it in selectors, `stripe` is its account's
/// colour, `accounts` fills the picker, `on` takes the clicks.
pub fn card<V: 'static>(t: &Theme, id: &str, f: &Face, stripe: Hsla, accounts: &[Who], cx: &mut Context<V>, on: impl Fn(&mut V, Act, &mut Window, &mut Context<V>) + Clone + 'static) -> AnyElement {
    let sel = |s: &str| format!("{id}-{s}");
    let click = |act: Act, cx: &mut Context<V>| -> OnClick {
        let on = on.clone();
        Box::new(cx.listener(move |v, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on(v, act.clone(), window, cx)
        }))
    };
    let main = t.hsla(if f.faint { "text.tertiary" } else { "text.primary" });
    let badge = div()
        .debug_selector({
            let s = sel("badge");
            move || s.clone()
        })
        .flex_none()
        .w(px(44.))
        .h(px(46.))
        .rounded(px(8.))
        .bg(t.hsla("bg.window"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(tx(f.month.clone(), 9., 11., 700., t.hsla("critical.text"), false).probe(sel("month")))
        .child(tx(f.day.clone(), 18., 22., 600., t.hsla("text.primary"), false).probe(sel("day")));
    let (chip_icon, chip_text, chip_tone) = &f.chip;
    let chip = div()
        .debug_selector({
            let s = sel("chip");
            move || s.clone()
        })
        .flex()
        .flex_none()
        .ml_auto()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(5.))
        .bg(t.hsla("bg.row.hover"))
        .child(icon(chip_icon, 12., tone(t, *chip_tone)))
        .child(tx(chip_text.clone(), 12., 15., 500., tone(t, *chip_tone), false).probe(sel("chip-label")));
    // In a narrow pane the chip drops below the title, and the lines wrap.
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(12.))
                .gap_y(px(3.))
                .child(div().flex().flex_1().min_w(px(120.)).child(tx(f.title.clone(), 15., 18., 600., main, false).min_w_0().truncate().probe(sel("title"))))
                // 21 pt beside an 18 pt title: the time keeps its place.
                .child(chip.mb(px(-3.))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(8.))
                .child(tx(f.time.clone(), 13., 16., 400., main, false).min_w_0().probe(sel("time")))
                .children(f.was.clone().map(|w| tx(w, 12., 15., 400., t.hsla("text.tertiary"), false).probe(sel("was")))),
        )
        .child(div().flex().child(tx(f.sub.clone(), 12., 15., 400., t.hsla("text.secondary"), false).min_w_0().probe(sel("sub"))));
    let mut actions = div().flex().flex_wrap().items_center().gap(px(6.)).min_h(px(26.));
    for (k, b) in f.buttons.iter().enumerate() {
        actions = actions.child(push(t, sel(&format!("button-{k}")), b, false).on_click(click(b.act.clone(), cx)));
    }
    if let Some(w) = &f.picker {
        let mut picker = div().relative().child(
            div()
                .id(gpui::ElementId::Name(sel("picker").into()))
                .debug_selector({
                    let s = sel("picker");
                    move || s.clone()
                })
                .role(Role::ComboBox)
                .aria_label(format!("Add to the calendar of {}", w.label))
                .aria_expanded(f.picking)
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(t.hsla("bg.row.hover"))
                .cursor_pointer()
                .child(div().size(px(7.)).flex_none().rounded_full().bg(account_colour(t, w.colour)))
                .child(tx(w.label.clone(), 13., 16., 500., t.hsla("text.primary"), false).probe(sel("picker-label")))
                .child(icon("chevrons-up-down", 12., t.hsla("text.secondary")))
                .on_click(click(Act::Fold(invite::Fold::Accounts), cx)),
        );
        if f.picking {
            let mut list = div().absolute().top(px(30.)).left_0().p(px(4.)).rounded(px(8.)).bg(t.hsla("bg.raised")).border_1().border_color(t.hsla("border.subtle")).shadow_md().occlude().flex().flex_col();
            for (k, a) in accounts.iter().enumerate() {
                list = list.child(
                    div()
                        .id(gpui::ElementId::Name(sel(&format!("account-{k}")).into()))
                        .debug_selector({
                            let s = sel(&format!("account-{k}"));
                            move || s.clone()
                        })
                        .role(Role::MenuItem)
                        .aria_label(a.label.clone())
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(5.))
                        .hover(|d| d.bg(t.hsla("bg.row.hover")))
                        .cursor_pointer()
                        .child(div().size(px(7.)).flex_none().rounded_full().bg(account_colour(t, a.colour)))
                        .child(tx(a.label.clone(), 13., 16., 400., t.hsla("text.primary"), false).whitespace_nowrap())
                        .on_click(click(Act::Calendar(a.id.clone()), cx)),
                );
            }
            picker = picker.child(deferred(list));
        }
        actions = actions.child(picker);
    }
    if let Some(j) = &f.join {
        let label = format!("Join {}", j.service);
        actions = actions.child(div().flex_1()).child(
            div()
                .id(gpui::ElementId::Name(sel("join").into()))
                .debug_selector({
                    let s = sel("join");
                    move || s.clone()
                })
                .role(Role::Link)
                .aria_label(label.clone())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .child(icon("video", 14., tone(t, Tone::Accent)))
                .child(tx(label, 13., 16., 500., tone(t, Tone::Accent), false).probe(sel("join-label")))
                .on_click(click(Act::Open(j.url.clone()), cx)),
        );
    }
    let (note_icon, note, note_tone) = &f.note;
    let quiet = if *note_tone == Tone::Muted { t.hsla("text.tertiary") } else { tone(t, *note_tone) };
    let own = id.to_string();
    div()
        .id(gpui::ElementId::Name(id.to_string().into()))
        .debug_selector(move || own.clone())
        .role(Role::Group)
        .aria_label(format!("Invite: {}. {}. {}. {}", f.title, f.time, f.chip.1, note))
        .w_full()
        .rounded(px(8.))
        .bg(t.hsla("bg.sidebar"))
        .border_l_3()
        .border_color(stripe)
        .p(px(14.))
        .pl(px(11.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(div().flex().items_start().gap(px(12.)).child(badge).child(words))
        .child(actions)
        .child(
            div()
                .border_t_1()
                .border_color(t.hsla("border.subtle"))
                // The design strokes the line inside its 10 pt.
                .pt(px(9.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(note_icon, 13., quiet))
                .child(tx(note.clone(), 12., 15., 400., tone(t, *note_tone), false).flex_1().min_w_0().probe(sel("note"))),
        )
        .into_any_element()
}

pub(crate) fn account_colour(t: &Theme, n: u8) -> Hsla {
    crate::theme::to_hsla(t.account_color(usize::from(n.max(1)) - 1))
}

/// The accounts an invite may be answered or added in: the mail's own first.
pub fn accounts(shared: &SharedRef, mail: &AccountId) -> Vec<Who> {
    let calendars = crate::integration::hub().map(|h| h.calendars.lock().unwrap().clone()).unwrap_or_default();
    let s = shared.borrow();
    let mut out: Vec<Who> = s
        .settings
        .accounts
        .iter()
        .filter(|a| a.id == mail.as_str() || calendars.contains_key(&a.account_id()))
        .map(|a| Who { id: a.account_id(), label: a.name.clone(), address: a.address.clone(), colour: a.color, granted: calendars.get(&a.account_id()).is_some_and(|c| c.granted()) })
        .collect();
    out.sort_by_key(|w| w.id != *mail);
    out
}

/// The address an invite was sent to: the account's own, one of its aliases,
/// or the guest the message itself names; empty when it cannot be told.
fn sent_to(i: &Invite, who: &Who, headers: &str) -> String {
    let aliases = crate::integration::hub().and_then(|h| h.aliases.lock().unwrap().get(&who.id).cloned()).unwrap_or_default();
    let guest = |a: &str| i.attendees.iter().any(|g| g.email.eq_ignore_ascii_case(a));
    if guest(&who.address) {
        return who.address.clone();
    }
    let named = headers.to_lowercase();
    aliases.into_iter().find(|a| guest(a)).or_else(|| i.attendees.iter().map(|g| g.email.clone()).find(|e| !e.is_empty() && named.contains(e.as_str()))).unwrap_or_default()
}

/// The card above message `at`'s body, when it carries an invite no later
/// message of the thread replaces.
pub fn for_message(state: &mut ReaderState, at: usize, w: &SharedRef, t: &Theme, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let desk = invite::desk();
    let zone = desk.borrow().zone();
    let all: Vec<Option<Rc<Invite>>> = state.cards.iter().map(|c| c.invite.clone().flatten()).collect();
    let i = all[at].clone()?;
    let mail = state.cards[at].account.clone();
    let key = invite::Key::new(&mail, &i);
    let same = |o: &Option<Rc<Invite>>| o.as_ref().filter(|o| invite::Key::new(&mail, o) == key).cloned();
    if all[at + 1..].iter().filter_map(same).any(|o| o.sequence >= i.sequence) {
        return None;
    }
    let earlier = all[..at].iter().rev().filter_map(same).find(|o| o.sequence < i.sequence).map(|o| (o.start.clone(), o.end.clone()));
    let who = accounts(w, &mail);
    let first = who.first().filter(|a| a.id == mail)?;
    let c = &state.cards[at];
    let headers: String = ["To", "Cc", "Delivered-To", "X-Original-To"].iter().filter_map(|n| c.parsed.header(n)).map(|h| h.value.as_str()).collect::<Vec<_>>().join(" ");
    let sent = sent_to(&i, first, &headers);
    let now_ms = w.borrow().clock_ms();

    let mut d = desk.borrow_mut();
    let target = d.entry(&key).remembered.calendar_of(&mail);
    d.seen(&key, who.iter().any(|x| x.id == target && x.granted));
    let e = d.entry(&key).clone();
    drop(d);
    kick(w, cx);
    let email = e.remembered.email_key().and_then(|k| {
        let eng = crate::compose::engine(w);
        let eng = eng.borrow();
        let s = eng.sends.iter().find(|s| s.key == k)?;
        Some(if s.state == crate::compose::store::SendState::Held { invite::Email::Held } else { invite::Email::Outbox })
    });
    let face = invite::face(&e, &Facts { invite: &i, accounts: &who, sent_to: &sent, earlier, now_ms, zone: &zone, email });
    let stripe = account_colour(t, first.colour);
    let accounts = who.clone();
    Some(card(t, &format!("invite-{at}"), &face, stripe, &accounts, cx, move |v: &mut MainView, act, _, cx| {
        let next = invite::desk().borrow_mut().click(&key, &i, &who, act);
        match next {
            Next::Redraw => {}
            Next::OpenUrl(u) => cx.open_url(&u),
            Next::Mail(a) => email_answer(&mut v.model, &key, &i, &who[0], &sent, a),
        }
        if invite::desk().borrow().sheet.is_some() {
            show_sheet(&mut v.model, true);
        }
        let shared = v.model.shared.clone();
        kick(&shared, cx);
        cx.notify();
    }))
}

const NOT_PREPARED: &str = "Fini couldn't prepare your answer, so it was not sent.";

/// "Email my answer" (REQ-ATT-41): into the undo-send hold, like any send.
fn email_answer(w: &mut WindowModel, key: &invite::Key, i: &Invite, mail: &Who, sent_to: &str, a: Answer) {
    let me = if sent_to.is_empty() { mail.address.clone() } else { sent_to.to_string() };
    let eng = crate::compose::engine(&w.shared);
    let (now, zone) = (w.shared.borrow().clock_ms(), invite::desk().borrow().zone());
    let name = i.attendees.iter().find(|g| g.email.eq_ignore_ascii_case(&me)).map(|g| g.name.clone()).filter(|n| !n.is_empty());
    let name = name.or_else(|| eng.borrow().identities.account(&key.account).map(|x| x.display_name.clone())).unwrap_or_default();
    let Some(letter) = invite::letter(i, &Person { name, email: me.clone() }, a, now, &zone) else { return };
    let held = eng.borrow_mut().hold_invite_reply(&key.account, &me, letter);
    let Some((send, release)) = held else {
        w.toast = Some(NOT_PREPARED.into());
        return;
    };
    invite::desk().borrow_mut().mailed(key, a, send.clone());
    crate::compose::held(w, &eng, &key.account, &send, release);
}

pub(crate) fn show_sheet(w: &mut WindowModel, on: bool) {
    crate::areas::with_area(w, |a: &mut crate::reader::ReaderArea, _| a.consent.set(on));
}

/// Whether this window is the one asking.
pub(crate) fn sheet_shown(w: &WindowModel) -> bool {
    crate::areas::area_ref::<crate::reader::ReaderArea>(w).is_some_and(|a| a.consent.get())
}

/// Start the invites' waiting jobs. Each result comes back on the UI thread,
/// whichever windows are open by then; the UI polls for it as Settings does.
pub fn kick(shared: &SharedRef, cx: &mut App) {
    let jobs = invite::desk().borrow_mut().take_jobs();
    if jobs.is_empty() {
        return;
    }
    let calendars = crate::integration::hub().map(|h| h.calendars.lock().unwrap().clone()).unwrap_or_default();
    for job in jobs {
        let slot: std::sync::Arc<std::sync::Mutex<Option<invite::Done>>> = Default::default();
        let (to, calendars, shared) = (slot.clone(), calendars.clone(), shared.clone());
        crate::integration::runtime::spawn_calendar(async move {
            let d = invite::run(job, calendars, crate::compose::engine::human()).await;
            *to.lock().unwrap() = Some(d);
        });
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let Some(d) = slot.lock().unwrap().take() else { continue };
            let _ = cx.update(|cx| {
                finish(&shared, d);
                kick(&shared, cx);
                cx.refresh_windows();
            });
            return;
        })
        .detach();
    }
}

/// Take a finished job, and keep what it says about the permission in Settings.
pub fn finish(shared: &SharedRef, d: invite::Done) {
    let (now, addresses) = {
        let s = shared.borrow();
        (s.clock_ms(), s.settings.accounts.iter().map(|a| (a.id.clone(), a.address.clone())).collect::<Vec<_>>())
    };
    let address = |id: &AccountId| addresses.iter().find(|(a, _)| a == id.as_str()).map(|(_, x)| x.clone()).unwrap_or_default();
    let desk = invite::desk();
    let mut desk = desk.borrow_mut();
    desk.done(d, address, now);
    keep_grants(shared, &mut desk);
}

/// Keep in Settings what jobs learned of the permission.
pub fn keep_grants(shared: &SharedRef, desk: &mut Desk) {
    let mut s = shared.borrow_mut();
    for (id, on) in desk.take_grants() {
        if let Some(a) = s.settings.accounts.iter_mut().find(|a| a.id == id.as_str()) {
            if !on && a.calendar_access {
                desk.lost.insert(id);
            }
            a.calendar_access = on;
        }
    }
}

/// The consent sheet over the window that asked (frame "Calendar — Google Consent").
pub fn sheet(w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    // One question at a time.
    if !question::draws(w, "calendar-consent") {
        return None;
    }
    let desk = invite::desk();
    let desk = desk.borrow();
    let s = desk.sheet.as_ref()?;
    let (t, who) = {
        let sh = w.shared.borrow();
        let a = sh.settings.accounts.iter().find(|a| a.id == s.calendar.as_str())?;
        (sh.theme(), Who { id: a.account_id(), label: a.name.clone(), address: a.address.clone(), colour: a.color, granted: false })
    };
    let mut b = |id| choice(&t, w, id, cx);
    let body = match s.step {
        Step::Explain => {
            let (heading, pending) = asks(s, &who);
            explain(&t, heading, pending, &who, b("consent-not-now"), b("consent-continue"))
        }
        Step::Waiting => waiting(&t, b("consent-cancel")),
        Step::Declined => declined(&t, refused(s), b("consent-open-google"), b("consent-try-again")),
    };
    Some(over(&t, body))
}

/// The sheet over its dimmed window.
pub(crate) fn over(t: &Theme, body: AnyElement) -> AnyElement {
        div()
            .id("calendar-consent-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(t.hsla("bg.overlay.scrim"))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(60.))
            .child(body)
            .into_any_element()
}

pub(crate) type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub(crate) const GOOGLE_CALENDAR: &str = "https://calendar.google.com/calendar/r";

/// The sheet's buttons, for the keys ([`crate::views::question`]). None is
/// chosen for the user: Continue ends in an answer that is sent, and the frame
/// has no ring (D197).
pub(crate) fn question(step: &Step) -> Question {
    match step {
        Step::Explain => Question::new("calendar-consent", &["consent-not-now", "consent-continue"], None, "consent-not-now"),
        Step::Waiting => Question::new("calendar-consent waiting", &["consent-cancel"], None, "consent-cancel"),
        // Google's answer brings this one, perhaps while someone types.
        Step::Declined => Question { by_itself: true, ..Question::new("calendar-consent declined", &["consent-open-google", "consent-try-again"], None, "consent-close") },
    }
}

/// The sheet's question in a mail window. `None` when this window does not ask.
pub fn asked(w: &WindowModel) -> Option<Question> {
    crate::areas::area_ref::<crate::reader::ReaderArea>(w).filter(|a| a.consent.get())?;
    let desk = invite::desk();
    let desk = desk.borrow();
    let s = desk.sheet.as_ref()?;
    w.shared.borrow().settings.accounts.iter().find(|a| a.id == s.calendar.as_str())?;
    Some(question(&s.step))
}

/// A button of the sheet was pressed, by mouse or key.
pub fn answer(v: &mut MainView, id: &str, cx: &mut Context<MainView>) {
    match id {
        "consent-continue" | "consent-try-again" => invite::desk().borrow_mut().consent_continue(),
        "consent-not-now" | "consent-cancel" | "consent-close" => invite::desk().borrow_mut().consent_close(),
        "consent-open-google" => {
            cx.open_url(GOOGLE_CALENDAR);
            invite::desk().borrow_mut().consent_close();
        }
        _ => return,
    }
    if invite::desk().borrow().sheet.is_none() {
        show_sheet(&mut v.model, false);
    }
    let shared = v.model.shared.clone();
    kick(&shared, cx);
    cx.notify();
}

/// A button of the sheet with what a click does.
fn choice(t: &Theme, w: &WindowModel, id: &'static str, cx: &mut Context<MainView>) -> AnyElement {
    let on = question::asked(w).and_then(|q| w.ring.at(&q)) == Some(id);
    around(t, on, id, button(t, id).on_click(cx.listener(move |v, _: &ClickEvent, window, cx| question::press(v, id, window, cx))))
}

/// `button` with the focus ring once Tab brought it there. The ring lies round
/// it and takes no room, so the sheet is drawn as in its frame.
pub(crate) fn around(t: &Theme, on: bool, id: &'static str, button: impl IntoElement) -> AnyElement {
    let ring = div().absolute().inset(px(-4.)).rounded(px(10.)).border_2().border_color(t.accent_hsla(AccentRole::FocusRing)).debug_selector(move || format!("ring-{id}"));
    div().relative().flex_none().child(button).when(on, |d| d.child(ring)).into_any_element()
}

fn sheet_button(t: &Theme, id: &'static str, label: &str, primary: bool, trail: Option<&'static str>) -> gpui::Stateful<gpui::Div> {
    let fg = t.hsla(if primary { "accent.on" } else { "text.primary" });
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label.to_string())
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(14.))
        .py(px(6.))
        .rounded(px(6.))
        .bg(if primary { t.accent_hsla(AccentRole::DefaultButton) } else { t.hsla("bg.row.hover") })
        .cursor_pointer()
        .child(tx(label.to_string(), 13., 16., if primary { 600. } else { 500. }, fg, false).probe(format!("{id}-label")))
        .children(trail.map(|i| icon(i, 13., fg)))
}

/// The explanation's heading, and what waits on the permission.
fn asks(s: &Sheet, who: &Who) -> (String, Option<String>) {
    let title = s.about.as_ref().map_or("", |(_, i)| i.summary.trim());
    match s.want {
        Want::Answer(a) => (format!("Answer invites from Fini on {}?", who.label), Some(format!("Your {} to {title} is sent as soon as you're back.", a.label()))),
        Want::Add => (format!("Use {}'s calendar in Fini?", who.label), Some(format!("{title} is added as soon as you're back."))),
        Want::Show => (format!("Show {}'s calendar in Fini?", who.label), None),
    }
}

pub(crate) fn explain(t: &Theme, heading: String, pending: Option<String>, who: &Who, not_now: AnyElement, go_on: AnyElement) -> AnyElement {
    let promises: [(bool, &str); 5] = [
        (true, "Fini reads your events to show them in the calendar"),
        (true, "Fini sets only your own answer: Yes, Maybe or No"),
        // The frame says "never creates"; Add to Google Calendar does, on a click (D182).
        (false, "Fini never moves or deletes an event, or adds one unless you click Add"),
        (false, "Agents over MCP can never answer for you"),
        (true, "Remove it any time in Settings › Calendar"),
    ];
    let mut list = div().flex().flex_col().gap(px(8.));
    for (k, (yes, text)) in promises.into_iter().enumerate() {
        let (i, c) = if yes { ("check", "success.text") } else { ("x", "critical.text") };
        list = list.child(div().flex().items_center().gap(px(10.)).child(icon(i, 14., t.hsla(c))).child(tx(text, 13., 16., 400., t.hsla("text.primary"), false).probe(format!("consent-promise-{k}"))));
    }
    div()
        .id("calendar-consent")
        .debug_selector(|| "calendar-consent".into())
        .role(Role::AlertDialog)
        .aria_label(heading.clone())
        .w(px(560.))
        .max_w_full()
        .p(px(27.))
        .rounded(px(12.))
        .bg(t.hsla("bg.window"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .shadow_xl()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(
                    div()
                        .debug_selector(|| "consent-tile".into())
                        .size(px(44.))
                        .flex_none()
                        .rounded(px(10.))
                        .bg(t.accent_hsla(AccentRole::Selection))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("calendar-check", 22., t.accent_hsla(AccentRole::Link))),
                )
                .child(
                    div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(tx(heading, 17., 21., 600., t.hsla("text.primary"), false).probe("consent-title")).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(7.)).flex_none().rounded_full().bg(account_colour(t, who.colour)))
                            .child(tx(format!("{} · {}", who.label, who.address), 12., 15., 400., t.hsla("text.secondary"), false).probe("consent-account")),
                    ),
                ),
        )
        .child(
            tx(
                "Your answer is saved on the event in Google Calendar, and Google tells the organiser, the same as clicking Yes in Google Calendar. To do that, Google asks you once to let Fini use your calendar.",
                13.,
                20.,
                400.,
                t.hsla("text.body"),
                false,
            )
            .probe("consent-explain"),
        )
        .child(
            div()
                .debug_selector(|| "consent-scopes".into())
                .rounded(px(8.))
                .bg(t.hsla("bg.sidebar"))
                .border_1()
                .border_color(t.hsla("border.subtle"))
                .p(px(13.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(tx("GOOGLE WILL ASK FOR", 11., 13., 600., t.hsla("text.tertiary"), false).probe("consent-scopes-heading"))
                .child(tx("View and edit events on all your calendars", 13., 16., 600., t.hsla("text.primary"), false).probe("consent-scope"))
                // Both permissions Google's page lists (D182); the frame predates the second.
                .child(tx("calendar.events, and calendar.calendarlist.readonly to list them", 11., 15., 400., t.hsla("text.tertiary"), true).probe("consent-scope-id")),
        )
        .child(list)
        .children(pending.map(|pending| {
            div()
                .debug_selector(|| "consent-pending".into())
                .rounded(px(8.))
                .bg(t.accent_hsla(AccentRole::Selection))
                .px(px(12.))
                .py(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon("send", 13., t.accent_hsla(AccentRole::Link)))
                .child(tx(pending, 12., 15., 400., t.accent_hsla(AccentRole::Link), false).flex_1().min_w_0().probe("consent-pending-text"))
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(tx("One time per account", 12., 15., 400., t.hsla("text.tertiary"), false).flex_1().probe("consent-footnote"))
                .child(not_now)
                .child(go_on),
        )
        .into_any_element()
}

/// The frame's small after-cards, in the sheet's place.
fn after(t: &Theme, id: &'static str, head: (&'static str, &str, Tone), body: String, buttons: Vec<AnyElement>) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::AlertDialog)
        .aria_label(format!("{}. {body}", head.1))
        .w(px(274.))
        .p(px(13.))
        .rounded(px(10.))
        .bg(t.hsla("bg.window"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(div().flex().items_center().gap(px(6.)).child(icon(head.0, 13., tone(t, head.2))).child(tx(head.1.to_string(), 12., 15., 600., tone(t, head.2), false).probe(format!("{id}-title"))))
        .child(tx(body, 12., 17., 400., t.hsla("text.secondary"), false).probe(format!("{id}-body")))
        .child(div().flex().flex_wrap().gap(px(6.)).children(buttons))
        .into_any_element()
}

fn small(t: &Theme, id: &str, label: &str) -> gpui::Stateful<gpui::Div> {
    push(t, id.into(), &Button { label: label.into(), act: Act::Add, look: Look::Plain, icon: None, trail: None }, true)
}

/// One of the sheet's buttons, as its frame draws it.
pub(crate) fn button(t: &Theme, id: &'static str) -> gpui::Stateful<gpui::Div> {
    match id {
        "consent-not-now" => sheet_button(t, id, "Not now", false, None),
        "consent-continue" => sheet_button(t, id, "Continue to Google", true, Some("external-link")),
        "consent-cancel" => small(t, id, "Cancel"),
        "consent-open-google" => small(t, id, "Open in Google Calendar"),
        _ => small(t, id, "Try again"),
    }
}

pub(crate) fn waiting(t: &Theme, cancel: AnyElement) -> AnyElement {
    after(t, "consent-waiting", ("globe", "Waiting for Google", Tone::Muted), "Finish in your browser, then come back. Nothing is sent until Google says yes.".into(), vec![cancel])
}

fn refused(s: &Sheet) -> String {
    let not = match s.want {
        Want::Answer(_) => "Your answer wasn't sent.",
        Want::Add => "The event wasn't added.",
        Want::Show => "The calendar isn't connected.",
    };
    match &s.why {
        Some(why) => format!("{not} {why}"),
        None if s.want == Want::Show => format!("{not} Fini will ask again when you choose Connect."),
        None => format!("{not} Fini will ask again next time you answer."),
    }
}

pub(crate) fn declined(t: &Theme, body: String, open: AnyElement, again: AnyElement) -> AnyElement {
    after(t, "consent-declined", ("circle-alert", "Permission not given", Tone::Warn), body, vec![open, again])
}
