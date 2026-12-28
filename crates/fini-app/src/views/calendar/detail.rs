//! The open event (frame "Calendar — Event Detail"), in the day grid's place.

use super::{button, cut, on, text, Draw};
use crate::calendar::answers::{self, Ask};
use crate::calendar::book::{self, Copy, Entry};
use crate::calendar::detail as say;
use crate::theme::AccentRole;
use crate::views::main::MainView;
use crate::views::probe::Probe;
use crate::views::reader::invite::account_colour;
use crate::views::reader::tx;
use accesskit::Role;
use fini_provider::calendar::{Event, Response};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClipboardItem, Context, Div, HighlightStyle, Hsla, InteractiveText, Stateful, StyledText, UnderlineStyle};

/// More guests than anyone reads here; Google Calendar has them all.
const GUESTS: usize = 100;

impl Draw<'_> {
    pub(super) fn detail(&self, w: f32, cx: &mut Context<MainView>) -> AnyElement {
        let (p, b) = (self.p, &self.p.book);
        let open = p.detail.as_ref().expect("an open event has its detail");
        let e = &open.entry;
        let copy = e.copy(p.shown);
        let ev = copy.event();
        let (first, faint) = (self.c("text.primary"), self.c("text.tertiary"));
        let row = |icon: &'static str, id: &str, column: Div| {
            let sel = format!("cal-detail-{id}");
            let mark = format!("{sel}-icon");
            div().debug_selector(move || sel.clone()).w_full().flex().items_start().gap(px(12.)).child(div().debug_selector(move || mark.clone()).flex_none().child(crate::icons::icon(icon, 16., faint))).child(column.flex_1().min_w_0())
        };

        let mut seen: Vec<usize> = vec![];
        for c in &e.copies {
            if !seen.contains(&c.account) {
                seen.push(c.account);
            }
        }
        let chip = |id: String| {
            let sel = id.clone();
            div().debug_selector(move || sel.clone()).flex_none().flex().items_center().gap(px(6.)).px(px(8.)).py(px(4.)).rounded(px(5.)).bg(self.c("bg.row.hover"))
        };
        let accounts = seen.iter().enumerate().map(|(n, a)| {
            let a = &b.accounts[*a];
            let dot = div().debug_selector(move || format!("cal-detail-dot-{n}")).size(px(7.)).rounded_full().flex_none().bg(account_colour(self.t, a.color));
            chip(format!("cal-detail-chip-{n}")).child(dot).child(text(a.name.clone(), 12., 400., self.c("text.secondary")).probe(format!("cal-detail-chip-label-{n}")))
        });
        let locked = chip("cal-detail-locked".into()).child(crate::icons::icon("lock", 12., self.c("text.secondary"))).child(text("Read-only", 12., 400., self.c("text.secondary")).probe("cal-detail-locked-label"));
        let chips = div().debug_selector(|| "cal-detail-chips".into()).max_w_full().self_start().flex().flex_wrap().gap(px(8.)).children(accounts.collect::<Vec<_>>()).child(locked);

        let zone = say::zone_line(ev, &b.zone).map(|z| tx(z, 12., 15., 400., faint, false).probe("cal-detail-zone"));
        let time = div().flex().flex_col().gap(px(3.)).child(tx(say::time_line(e, p.now, &b.zone), 13., 16., 500., first, false).probe("cal-detail-when")).children(zone);

        let join = ev.join.as_ref().map(|(_, url)| {
            let label = format!("Join {}", book::at(ev).unwrap_or("the meeting"));
            let (open, copied) = (url.clone(), url.clone());
            let on_accent = self.c("accent.on");
            let go = button("cal-detail-join-button", label.clone())
                .h(px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .bg(self.accent(AccentRole::DefaultButton))
                .cursor_pointer()
                .child(crate::icons::icon("video", 14., on_accent))
                .child(text(label, 13., 600., on_accent).probe("cal-detail-join-label"))
                .on_click(move |_, _, cx| cx.open_url(&open));
            let shown = url.trim_start_matches("https://").to_string();
            let copy = button("cal-detail-copy", "Copy link").cursor_pointer().child(crate::icons::icon("copy", 14., faint)).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone())));
            let line = div().flex().items_center().gap(px(10.)).child(go).child(cut(tx(shown, 12., 16., 400., faint, true).whitespace_nowrap()).probe("cal-detail-url")).child(copy);
            row("video", "join", line)
        });
        let place = Some(ev.location.trim()).filter(|l| !l.is_empty()).map(|l| row("map-pin", "place", div().child(tx(l.to_string(), 13., 16., 400., first, false).probe("cal-detail-place-text"))));

        let avatar = |size: f32, letters: String, letter: f32| div().size(px(size)).flex_none().rounded_full().bg(self.c("border.subtle")).flex().items_center().justify_center().child(text(letters, letter, 600., self.c("text.secondary")));
        let organiser = book::organiser(ev).map(|name| {
            let address = Some(ev.organizer.address.trim()).filter(|a| !a.is_empty() && *a != name);
            let sub = [address, Some("organiser")].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let line = div().flex().items_center().gap(px(10.)).child(avatar(24., say::initials(&ev.organizer), 10.).debug_selector(|| "cal-detail-avatar".into())).child(cut(text(name.to_string(), 13., 500., first)).probe("cal-detail-organiser-name")).child(cut(text(sub, 12., 400., faint)).probe("cal-detail-organiser-sub"));
            row("user-round", "organiser", line)
        });
        let own = copy.answer();
        // Of an event of a month only the user's own answer is known.
        let guests = (!ev.guests.is_empty() && !copy.brief).then(|| {
            let rows = ev.guests.iter().take(GUESTS).enumerate().map(|(n, g)| {
                let id = move |part: &str| format!("cal-guest-{n}{part}");
                let (name, letters) = if g.me { ("You".to_string(), "ME".into()) } else { (say::name(&g.person).to_string(), say::initials(&g.person)) };
                let note = if g.organizer { Some("organiser".into()) } else if g.me { Some(b.accounts[copy.account].name.clone()) } else { g.optional.then(|| "optional".to_string()) };
                let answer = own.filter(|_| g.me).unwrap_or(g.answer);
                let (icon, colour) = match answer {
                    Response::Accepted => ("circle-check", "success.text"),
                    Response::Declined => ("circle-x", "critical.text"),
                    Response::Tentative => ("circle-question-mark", "warning.text"),
                    Response::NeedsAction => ("clock-3", "text.tertiary"),
                };
                let (sel, said) = (id(""), id("-answer"));
                let state = div().debug_selector(move || said.clone()).w(px(76.)).flex_none().flex().items_center().gap(px(4.)).child(crate::icons::icon(icon, 13., self.c(colour))).child(text(answers::label(answer), 12., 400., self.c(colour)).probe(id("-answer-label")));
                div()
                    .debug_selector(move || sel.clone())
                    .w_full()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(avatar(22., letters, 9.))
                    .child(cut(text(name, 13., 400., first)).flex_1().probe(id("-name")))
                    .children(note.map(|n| text(n, 12., 400., faint).probe(id("-note"))))
                    .child(state)
            });
            let more = ev.guests.len().checked_sub(GUESTS).filter(|n| *n > 0).map(|n| text(format!("+ {n} more in Google Calendar"), 12., 400., faint));
            let list = div().debug_selector(|| "cal-guests".into()).w_full().pt(px(6.)).flex().flex_col().gap(px(6.)).children(rows.collect::<Vec<_>>()).children(more);
            row("users", "guests", div().flex().flex_col().gap(px(3.)).child(tx(say::guest_line(ev, own), 13., 16., 500., first, false).probe("cal-detail-guest-line")).child(list))
        });
        let answerable: Vec<_> = e.copies.iter().enumerate().filter(|(_, c)| c.answer().is_some() && !open.gone).collect();
        let several = answerable.len() > 1;
        let own_rows = answerable.into_iter().enumerate().map(|(n, (_, c))| row("message-square-reply", &format!("answer-{n}"), self.answer(n, e, c, several, cx))).collect::<Vec<_>>();
        let about = Some(ev.description.trim()).filter(|d| !d.is_empty()).map(|d| row("file-text", "about", div().child(self.about(d))));

        div()
            .id("cal-detail")
            .debug_selector(|| "cal-detail".into())
            .role(Role::Article)
            .aria_label(e.title.clone())
            .w(px(w))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.a.detail)
            .child(
                div()
                    .w_full()
                    .px(px(if self.narrow { 18. } else { 40. }))
                    .py(px(if self.narrow { 14. } else { 24. }))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .children(self.narrow.then(|| self.back(cx)))
                    .child(chips)
                    .child(tx(e.title.clone(), 20., 24., 600., first, false).probe("cal-detail-title"))
                    .children(open.note.map(|n| tx(n, 13., 18., 400., self.c("text.secondary"), false).probe("cal-detail-missing")))
                    .child(row("clock-3", "time", time))
                    .children(join)
                    .children(place)
                    .children(organiser)
                    .children(guests)
                    .children(own_rows)
                    .children(about)
                    .child(self.foot(e, ev, cx)),
            )
            .into_any_element()
    }

    fn back(&self, cx: &mut Context<MainView>) -> Stateful<Div> {
        let link = self.accent(AccentRole::Link);
        button("cal-back", "Back").flex().items_center().gap(px(2.)).cursor_pointer().child(crate::icons::icon("chevron-left", 14., link)).child(text("Back", 13., 500., link)).on_click(on(cx, |a, _| { a.close(); }))
    }

    /// Yes, Maybe and No on one calendar, for this date only.
    fn answer(&self, n: usize, e: &Entry, c: &Copy, several: bool, cx: &mut Context<MainView>) -> Div {
        let (p, b, ev) = (self.p, &self.p.book, c.event());
        let account = &b.accounts[c.account];
        let stand = answers::stand(&account.id, ev);
        let series = answers::before(&answers::keys(&account.id, ev)[0]).is_some_and(|x| x.whole());
        let now = stand.waits.as_ref().map(|w| w.answer).or(c.answer());
        let parts = [Response::Accepted, Response::Tentative, Response::Declined].map(|r| {
            let l = answers::label(r);
            let id = format!("cal-answer-{n}-{}", l.to_lowercase());
            let given = now == Some(r);
            let (weight, fg) = if given { (600., self.c("accent.on")) } else { (500., self.c("text.primary")) };
            let part = button(id.clone(), format!("{l}: {}", e.title)).aria_selected(given).px(px(14.)).py(px(4.)).rounded(px(5.)).when(given, |d| d.bg(self.accent(AccentRole::DefaultButton))).child(text(l, 12., weight, fg).probe(format!("{id}-label")));
            let ask = Ask::new(&account.id, e, c, false, r).filter(|_| !given && !stand.busy);
            // Back to the answer Google has: nothing is left to send. Not when
            // the series' answer waits: this date keeps its own, which goes after it.
            let alone = |w: &Ask| c.answer() == Some(r) && !w.whole() && !series;
            let undo = stand.waits.clone().filter(alone);
            part.when_some(ask, |d, ask| {
                d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                    match &undo {
                        Some(w) => answers::take_back(w),
                        None => answers::give(ask.clone(), v.model.shared.borrow().clock_ms()),
                    }
                    cx.notify();
                }))
            })
        });
        let switch = div().debug_selector(move || format!("cal-answer-{n}")).flex_none().flex().gap(px(2.)).p(px(2.)).rounded(px(6.)).bg(self.c("bg.row.hover")).when(stand.busy, |d| d.opacity(0.6)).children(parts);
        let faint = self.c("text.tertiary");
        let (words, colour) = match (&stand, c.answer()) {
            (s, _) if s.busy => ("Sending…".into(), faint),
            (s, _) if s.waits.is_some() => (self.waits(s.waits.as_ref().expect("waits")), self.c("warning.text")),
            (answers::Stand { error: Some(why), .. }, _) => (why.clone(), self.c("warning.text")),
            (_, r) => {
                let told = r.and_then(|r| answers::given(&account.id, ev, r)).map(|(at, told)| say::answered(at, told, ev, p.now, &b.zone));
                let one = ev.series.is_some().then(|| "This date only".to_string());
                (one.into_iter().chain(told).collect::<Vec<_>>().join(" · "), faint)
            }
        };
        let name = several.then(|| text(account.name.clone(), 12., 500., self.c("text.secondary")).w(px(80.)).flex_none());
        div().flex().items_center().gap(px(12.)).children(name).child(switch).child(div().min_w_0().flex_1().child(tx(words, 12., 15., 400., colour, false).probe(format!("cal-answer-{n}-note")))).children(stand.waits.filter(|_| !stand.busy).map(|w| self.take_back(format!("cal-answer-{n}-back"), w, cx)))
    }

    /// `Yes waits: it goes when Fini is back online`
    pub(super) fn waits(&self, w: &Ask) -> String {
        format!("{}{} waits, and goes when Google can be reached", answers::label(w.answer), if w.whole() { " to every date" } else { "" })
    }

    pub(super) fn take_back(&self, id: String, w: Ask, cx: &mut Context<MainView>) -> Stateful<Div> {
        button(id, format!("Take back {}: {}", answers::label(w.answer), w.title)).cursor_pointer().child(text("Take back", 12., 500., self.accent(AccentRole::Link))).on_click(cx.listener(move |_, _, _, cx| {
            answers::take_back(&w);
            cx.notify();
        }))
    }

    /// Plain text. Its https links open in the browser; nothing is loaded.
    fn about(&self, s: &str) -> Div {
        let links = say::links(s);
        let style = HighlightStyle { color: Some(self.accent(AccentRole::Link)), underline: Some(UnderlineStyle { thickness: px(1.), ..Default::default() }), ..Default::default() };
        let words = StyledText::new(s.to_string()).with_highlights(links.iter().map(|(r, _)| (r.clone(), style)).collect::<Vec<_>>());
        let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
        let colour: Hsla = self.c("text.body");
        div().text_size(px(13.)).line_height(px(20.)).font_weight(gpui::FontWeight(400.)).text_color(colour).probe("cal-detail-text").child(InteractiveText::new("cal-detail-about-text", words).on_click(ranges, move |n, _, cx| cx.open_url(&urls[n])))
    }

    fn foot(&self, e: &Entry, ev: &Event, cx: &mut Context<MainView>) -> Div {
        let push = |id: &'static str, icon: &'static str, label: &'static str| {
            button(id, label)
                .px(px(10.))
                .py(px(5.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .bg(self.c("bg.row.hover"))
                .cursor_pointer()
                .child(crate::icons::icon(icon, 13., self.accent(AccentRole::Link)))
                .child(text(label, 12., 500., self.c("text.primary")).probe(format!("{id}-label")))
        };
        let thread = e.copies.iter().find_map(|c| say::mail(&self.p.book.accounts[c.account].id, &c.event().ical_uid));
        let mail = thread.map(|t| {
            push("cal-detail-mail", "mail", "Open the invite email").on_click(cx.listener(move |v, _, window, cx| {
                if !v.model.open_thread(&t) {
                    crate::views::main::model::notice(&v.model.shared, "Fini doesn't list that mail any more.".into());
                }
                v.after_change(window, cx);
            }))
        });
        let url = say::link(e, ev, &self.p.book.zone);
        let web = push("cal-detail-web", "external-link", "Open in Google Calendar").on_click(move |_, _, cx| cx.open_url(&url));
        let foot = div().debug_selector(|| "cal-detail-foot".into()).w_full().pt(px(13.)).border_t_1().border_color(self.c("border.subtle")).flex().flex_wrap().items_center().gap(px(10.));
        foot.children(mail).child(web).child(text("Fini doesn't edit events", 12., 400., self.c("text.tertiary")).probe("cal-detail-note"))
    }
}
