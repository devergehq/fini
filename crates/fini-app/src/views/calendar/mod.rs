//! Drawing for the Calendar view (frames "Calendar — Agenda" and "Calendar —
//! States") and its rows in the sidebar.

mod detail;
pub mod month;
mod week;

use crate::calendar::answers::{self, Ask};
use crate::calendar::area::{names, CalendarArea, Mode, Page, Panel, GRID_TOP, HOUR, LIST_TOP, NARROW};
use crate::calendar::book::{self, Copy, Entry, Line, DAYS};
use crate::calendar::live::{self, Attempt};
use crate::reader::invite;
use crate::state::mailbox::View;
use crate::theme::{AccentRole, Theme};
use crate::views::main::MainView;
use crate::views::probe::Probe;
use crate::views::reader::invite::{account_colour, kick, show_sheet};
use crate::views::reader::tx;
use accesskit::Role;
use fini_core::ids::AccountId;
use fini_provider::calendar::Response;
use gpui::prelude::*;
use gpui::{canvas, div, px, AnyElement, App, ClickEvent, Context, Div, Hsla, SharedString, Stateful, Window};

const LIST: f32 = 440.;

fn text(s: impl Into<SharedString>, size: f32, weight: f32, c: Hsla) -> Div {
    tx(s, size, (size * 1.21).round(), weight, c, false).whitespace_nowrap()
}

/// One line that ends in … where the room does.
fn cut(d: Div) -> Div {
    d.min_w_0().overflow_hidden().text_ellipsis()
}

fn button(id: impl Into<String>, label: impl Into<SharedString>) -> Stateful<Div> {
    let id = id.into();
    let sel = id.clone();
    div().id(SharedString::from(id)).debug_selector(move || sel.clone()).role(Role::Button).aria_label(label.into()).flex_none()
}

/// Do something in the window's Calendar, then redraw.
fn on(cx: &mut Context<MainView>, f: impl Fn(&mut CalendarArea, &mut crate::views::main::model::WindowModel) + 'static) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> {
    Box::new(cx.listener(move |v, _, window, cx| {
        crate::areas::with_area(&mut v.model, |a: &mut CalendarArea, w| f(a, w));
        v.after_change(window, cx);
    }))
}

/// `Design review: onboarding` where only a few words fit: `Design review`.
fn brief(title: &str) -> &str {
    title.split_once(": ").map(|(a, _)| a).filter(|a| a.contains(' ')).unwrap_or(title)
}

fn plural(n: usize, one: &str) -> String {
    match n {
        0 => format!("No {one}s"),
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// The sidebar's next meeting: `Next · 10:30 Design review`, `in 25 min ·
/// Google Meet`, and its entry in the book.
pub fn next_row(now: i64) -> Option<(usize, String, String)> {
    let b = live::book();
    let n = live::summary(now).next?;
    let e = &b.entries[n];
    let ev = e.copies[0].event();
    let sub = [Some(book::how_soon(e.start_ms, now, &b.zone)), book::at(ev).map(str::to_string)];
    Some((n, format!("Next · {} {}", book::short_clock(e.start_ms, &b.zone), brief(&e.title)), sub.into_iter().flatten().collect::<Vec<_>>().join(" · ")))
}

/// The view, `w` points wide.
pub fn pane(v: &MainView, t: &Theme, w: f32, cx: &mut Context<MainView>) -> AnyElement {
    let m = &v.model;
    let Some(a) = crate::areas::area_ref::<CalendarArea>(m) else { return div().into_any_element() };
    let narrow = w < NARROW;
    a.set_narrow(narrow);
    let base = div().id("calendar").debug_selector(|| "calendar".into()).role(Role::Main).aria_label("Calendar").size_full().flex().flex_col().bg(t.hsla("bg.window"));
    let Some(p) = a.page(m) else {
        // The days are being made: a moment, unless an account still loads.
        return base.children(a.first(m).map(|p| div().flex_1().child(panel(t, &p, m.shared.borrow().clock_ms(), cx)))).into_any_element();
    };
    match p.mode {
        Mode::Agenda => a.place(&p),
        Mode::Week if !narrow => a.place_week(&p),
        Mode::Week | Mode::Month => {}
    }
    let d = Draw { t, p: &p, a, narrow };
    let body = div().debug_selector(|| "cal-body".into()).flex_1().min_h_0().w_full().flex().border_t_1().border_color(t.hsla("border.subtle"));
    let body = if p.alone() {
        body.children(p.panel.as_ref().map(|x| panel(t, x, p.now, cx)))
    } else if p.mode != Mode::Agenda {
        body.child(if narrow { d.dots(w, m.height, cx) } else if p.mode == Mode::Week { d.week(w, cx) } else { d.month(w, cx) })
    } else {
        let (list, side) = if narrow { (w, w) } else { (LIST, w - LIST) };
        body.when(!narrow || !p.open, |b| b.child(d.list(list, m.height, cx))).when(p.open, |b| b.child(d.detail(side, cx))).when(!narrow && !p.open, |b| b.child(d.grid(side, cx)))
    };
    // What lies under the menu of views takes no click while it is open: neither
    // a day, nor the menu's own button, which would open it again.
    let under = a.menu_is_open().then(|| gpui::deferred(div().id("cal-views-under").absolute().top_0().left_0().size_full().occlude()));
    base.relative().child(if narrow { d.narrow_header(cx) } else { d.header(m, cx) }).children(d.strip(cx)).child(body).children(under).into_any_element()
}

/// `Today`, `Tomorrow`, or `None` for the other days.
fn near(p: &Page, day: usize) -> Option<&'static str> {
    ["Today", "Tomorrow"].get(day.checked_sub(p.today)?).copied()
}

/// How far a day is that is none of Agenda's own: `5 days ago`, `in 40 days`.
fn away(p: &Page, day: usize) -> Option<String> {
    match day as i64 - p.today as i64 {
        -1 => Some("yesterday".into()),
        n if n < 0 => Some(format!("{} days ago", -n)),
        n if n >= DAYS as i64 => Some(format!("in {n} days")),
        _ => None,
    }
}

fn capital(s: &str) -> String {
    let mut all = s.chars();
    all.next().map(|c| c.to_uppercase().chain(all).collect()).unwrap_or_default()
}

/// `This week`, `Next week`, `3 weeks ago`
fn week_near(p: &Page) -> String {
    match (p.week.start / 7) as i64 - (p.today / 7) as i64 {
        0 => "This week".into(),
        1 => "Next week".into(),
        -1 => "Last week".into(),
        n if n < 0 => format!("{} weeks ago", -n),
        n => format!("In {n} weeks"),
    }
}

/// `This month`, `Last month`, `In 2 months`
fn month_near(p: &Page, first: usize) -> String {
    let months = |d: usize| i64::from(p.book.days[d].date.year()) * 12 + i64::from(p.book.days[d].date.month());
    match months(first) - months(p.today) {
        0 => "This month".into(),
        1 => "Next month".into(),
        -1 => "Last month".into(),
        n if n < 0 => format!("{} months ago", -n),
        n => format!("In {n} months"),
    }
}

/// The view's heading: `Tuesday 22 December`, `21 – 27 December`,
/// `28 December – 3 January`, `December 2026`; `short` in a narrow window.
pub fn title(p: &Page, short: bool) -> String {
    let days = &p.book.days;
    if p.mode == Mode::Agenda {
        return days[p.day].date.strftime(if short { "%a %-d %b" } else { "%A %-d %B" }).to_string();
    }
    if let Some(m) = p.month {
        return days[m].date.strftime("%B %Y").to_string();
    }
    let (from, to) = (days[p.week.start].date, days[p.week.end - 1].date);
    let full = if short { "%-d %b" } else { "%-d %B" };
    format!("{} – {}", from.strftime(if from.month() == to.month() { "%-d" } else { full }), to.strftime(full))
}

/// Under the date: `Today · 7 events · next: Design review in 25 min`.
pub fn subtitle(p: &Page) -> String {
    let b = &p.book;
    // Of a month its own days, not those of the others in its weeks.
    let days = match p.mode {
        Mode::Agenda => p.day..p.day + 1,
        Mode::Week => p.week.clone(),
        Mode::Month => p.month_days(),
    };
    let week = p.mode != Mode::Agenda;
    let n = if week { p.count(&days) } else { b.days[p.day].items.iter().filter(|i| b.is_shown(i, p.shown)).count() };
    // Before the first read Fini cannot say that there are none, nor of a day
    // of a month that was not read.
    let unread = p.alone() && matches!(p.panel, Some(Panel::Loading { .. } | Panel::Offline { as_of: None, .. } | Panel::Failed { as_of: None, .. })) || (week || p.far) && b.days[days.clone()].iter().any(|d| d.is_unread(p.shown));
    let count = (!unread).then(|| plural(n, "event"));
    let next = p.drawn.next.map(|n| &b.entries[n]).filter(|e| b.day_of(e.start_ms).is_some_and(|d| if week { days.contains(&p.today) && days.contains(&d) } else { p.day == p.today && d == p.today }));
    let next = next.map(|e| format!("next: {} {}", brief(&e.title), book::how_soon(e.start_ms, p.now, &b.zone)));
    let when = if let Some(m) = p.month { Some(month_near(p, m)) } else if week { Some(week_near(p)) } else { near(p, p.day).map(str::to_string).or_else(|| Some(capital(&away(p, p.day)?))) };
    // Not a day that looks free.
    let count = count.or_else(|| (week || p.far).then(|| "not read yet".into()));
    [when, count, next].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

struct Draw<'a> {
    t: &'a Theme,
    p: &'a Page,
    a: &'a CalendarArea,
    narrow: bool,
}

/// `Yes waits`: an answer to the event that is not sent yet.
fn waits(p: &Page, e: &Entry) -> Option<String> {
    let mut shown = e.copies.iter().filter(|c| p.shown.has(c.account));
    shown.find_map(|c| answers::waiting(&p.book.accounts[c.account].id, c.event())).map(|w| format!("{} waits", answers::label(w.answer)))
}

/// What an event's block in the day grid says of its answer.
pub fn block_note(p: &Page, e: &Entry) -> Option<String> {
    waits(p, e).or_else(|| (e.answer(p.shown) == Some(Response::NeedsAction)).then(|| "needs your answer".into()))
}

impl Draw<'_> {
    fn c(&self, token: &str) -> Hsla {
        self.t.hsla(token)
    }

    fn colour(&self, e: &Entry) -> Hsla {
        account_colour(self.t, self.p.book.accounts[e.copy(self.p.shown).account].color)
    }

    fn accent(&self, r: AccentRole) -> Hsla {
        self.t.accent_hsla(r)
    }

    fn near(&self, day: usize) -> Option<&'static str> {
        near(self.p, day)
    }

    fn today_button(&self, bg: &str, cx: &mut Context<MainView>) -> Stateful<Div> {
        button("cal-today", "Today")
            .px(px(10.))
            .py(px(4.))
            .rounded(px(5.))
            .bg(self.c(bg))
            .cursor_pointer()
            .child(text("Today", 12., 500., self.c("text.primary")).probe("cal-today-label"))
            .on_click(cx.listener(|v, _, window, cx| v.run("fini.calendar.today", None, window, cx)))
    }

    fn header(&self, m: &crate::views::main::model::WindowModel, cx: &mut Context<MainView>) -> Div {
        let (p, b) = (self.p, &self.p.book);
        let (previous, following) = match p.mode {
            Mode::Agenda => ("Previous day", "Next day"),
            Mode::Week => ("Previous week", "Next week"),
            Mode::Month => ("Previous month", "Next month"),
        };
        let chips = b.accounts.iter().enumerate().filter(|(_, x)| m.filter.is_empty() || m.filter.contains(&x.id)).map(|(n, x)| {
            let (off, id) = (self.a.is_hidden(&x.id), x.id.clone());
            let dot = account_colour(self.t, x.color);
            button(format!("cal-chip-{n}"), format!("{}, {}", x.name, if off { "hidden" } else { "shown" }))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(5.))
                .bg(self.c("bg.row.hover"))
                .cursor_pointer()
                .when(off, |d| d.opacity(0.5))
                .child(div().debug_selector(move || format!("cal-chip-dot-{n}")).size(px(7.)).rounded_full().flex_none().when(!off, |d| d.bg(dot)).when(off, |d| d.border_1().border_color(dot)))
                .child(text(x.name.clone(), 12., 400., self.c("text.secondary")).probe(format!("cal-chip-label-{n}")))
                .on_click(on(cx, move |a, _| a.toggle(&id)))
        });
        let chips: Vec<_> = chips.collect();
        let arrow = |id: &'static str, icon: &'static str, label: &'static str, cmd: &'static str, live: bool, cx: &mut Context<MainView>| {
            button(id, label)
                .px(px(6.))
                .py(px(5.))
                .rounded(px(5.))
                .child(crate::icons::icon(icon, 14., self.c(if live { "text.secondary" } else { "text.tertiary" })))
                .when(!live, |d| d.opacity(0.5))
                .when(live, |d| d.cursor_pointer().on_click(cx.listener(move |v, _, window, cx| v.run(cmd, None, window, cx))))
        };
        let nav = div()
            .debug_selector(|| "cal-nav".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .bg(self.c("bg.row.hover"))
            .child(arrow("cal-previous", "chevron-left", previous, "fini.calendar.previous_day", p.leads(-1), cx))
            .child(self.today_button("bg.window", cx))
            .child(arrow("cal-next", "chevron-right", following, "fini.calendar.next_day", p.leads(1), cx));
        let views = Mode::ALL.map(|to| {
            let name = to.name();
            let id = format!("cal-view-{}", name.to_lowercase());
            let on_it = to == p.mode;
            // The frames of Agenda have the other two fainter than those of Week and Month.
            let (weight, colour) = if on_it { (600., "text.primary") } else { (400., if p.mode != Mode::Agenda { "text.secondary" } else { "text.tertiary" }) };
            button(id.clone(), name)
                .aria_selected(on_it)
                .px(px(12.))
                .py(px(4.))
                .rounded(px(5.))
                .when(on_it, |d| d.bg(self.c("bg.window")))
                .when(!on_it, |d| d.cursor_pointer().on_click(on(cx, move |a, w| a.turn(w, to))))
                .child(text(name, 12., weight, self.c(colour)).probe(format!("{id}-label")))
        });
        let switch = div().debug_selector(|| "cal-views".into()).flex_none().flex().items_center().gap(px(2.)).p(px(2.)).rounded(px(6.)).bg(self.c("bg.row.hover")).children(views);
        let back = p.back.map(|to| {
            button("cal-back-to", format!("Back to {}", to.name()))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(self.c("bg.row.hover"))
                .cursor_pointer()
                .child(crate::icons::icon("arrow-left", 14., self.c("text.secondary")))
                .child(text(to.name(), 12., 500., self.c("text.primary")).probe("cal-back-to-label"))
                .on_click(on(cx, |a, _| { a.back(); }))
        });
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(cut(text(title(p, false), 22., 600., self.c("text.primary"))).probe("cal-title"))
            .child(cut(text(subtitle(p), 12., 400., self.c("text.tertiary"))).probe("cal-subtitle"));
        div()
            .debug_selector(|| "cal-header".into())
            .flex_none()
            .h(px(82.))
            .px(px(28.))
            .pt(px(20.))
            .pb(px(16.))
            .flex()
            .items_center()
            .gap(px(16.))
            .children(back)
            .child(title)
            .child(div().flex_none().flex().items_center().gap(px(6.)).children(chips))
            .child(nav)
            .child(switch)
    }

    /// Agenda, Week and Month under the narrow window's button.
    fn view_menu(&self, cx: &mut Context<MainView>) -> AnyElement {
        let rows = Mode::ALL.map(|to| {
            let on_it = to == self.p.mode;
            button(format!("cal-view-{}", to.name().to_lowercase()), to.name())
                .role(Role::MenuItem)
                .aria_selected(on_it)
                .h(px(25.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|d| d.bg(self.c("border.subtle")))
                .child(div().size(px(12.)).flex_none().when(on_it, |d| d.child(crate::icons::icon("check", 12., self.c("text.primary")))))
                .child(text(to.name(), 12., 400., self.c("text.primary")))
                .on_click(on(cx, move |a, w| if on_it { a.set_menu(false) } else { a.turn(w, to) }))
        });
        let list = div()
            .id("cal-views-list")
            .debug_selector(|| "cal-views-list".into())
            .role(Role::Menu)
            .aria_label("View")
            .absolute()
            .top(px(28.))
            .right_0()
            .occlude()
            .min_w(px(120.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(self.c("bg.row.hover"))
            .border_1()
            .border_color(self.c("border.subtle"))
            .shadow_lg()
            .flex()
            .flex_col()
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|v, _, window, cx| {
                crate::areas::with_area(&mut v.model, |a: &mut CalendarArea, _| a.set_menu(false));
                v.after_change(window, cx);
            }))
            .children(rows);
        gpui::deferred(list).with_priority(1).into_any_element()
    }

    fn narrow_header(&self, cx: &mut Context<MainView>) -> Div {
        let date = title(self.p, true);
        let menu = button("cal-view-menu", format!("View: {}", self.p.mode.name()))
            .relative()
            .cursor_pointer()
            .on_click(on(cx, |a, _| a.set_menu(!a.menu_is_open())))
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(5.))
            .bg(self.c("bg.row.hover"))
            .child(text(self.p.mode.name(), 12., 500., self.c("text.primary")).probe("cal-view-agenda-label"))
            .child(crate::icons::icon("chevron-down", 12., self.c("text.secondary")))
            .children(self.a.menu_is_open().then(|| self.view_menu(cx)));
        div()
            .debug_selector(|| "cal-header".into())
            .flex_none()
            .h(px(47.))
            .px(px(18.))
            .pt(px(14.))
            .pb(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(cut(text(date, 17., 600., self.c("text.primary"))).flex_1().probe("cal-title"))
            .child(self.today_button("bg.row.hover", cx))
            .child(menu)
    }

    /// `Today 3:00 – 3:30 pm`, `Thu 24 Dec 7:00 – 9:30 pm`
    fn when(&self, e: &Entry) -> String {
        let b = &self.p.book;
        let day = b.day_of(e.start_ms).unwrap_or(self.p.today);
        let name = match day == self.p.today {
            true => "Today".to_string(),
            false => b.days[day].date.strftime("%a %-d %b").to_string(),
        };
        format!("{name} {}", if e.band { "all day".into() } else { book::span(e.start_ms, e.end_ms, &b.zone) })
    }

    fn card(&self, n: usize, e: &Entry, c: &Copy, cx: &mut Context<MainView>) -> Div {
        let ev = c.event();
        let account = &self.p.book.accounts[c.account];
        let stand = answers::stand(&account.id, ev);
        let place = if self.narrow { None } else { book::at_short(ev) };
        let meta = [Some(self.when(e)), book::organiser(ev).map(str::to_string), place.map(str::to_string)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let ask_buttons = [(Response::Accepted, true), (Response::Tentative, false), (Response::Declined, false)].map(|(r, main)| {
            let l = answers::label(r);
            let id = format!("cal-ask-{n}-{}", l.to_lowercase());
            // Here an answer is to every date of a series (D204).
            let ask = Ask::new(&account.id, e, c, true, r).filter(|_| !stand.busy);
            let (bg, fg) = if main { (self.accent(AccentRole::DefaultButton), self.c("accent.on")) } else { (self.c("bg.row.hover"), self.c("text.primary")) };
            button(id.clone(), format!("{l}: {}", e.title)).px(px(10.)).py(px(4.)).rounded(px(5.)).bg(bg).when(stand.busy, |d| d.opacity(0.6)).child(text(l, 12., 500., fg).probe(format!("{id}-label"))).when_some(ask, |d, ask| {
                d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                    answers::give(ask.clone(), v.model.shared.borrow().clock_ms());
                    cx.notify();
                }))
            })
        });
        let buttons = div().flex_none().flex().gap(px(6.));
        let buttons = match stand.waits.clone().filter(|_| !stand.busy) {
            Some(w) => buttons.child(self.take_back(format!("cal-ask-{n}-back"), w, cx)),
            None => buttons.children(ask_buttons),
        };
        let title = cut(text(e.title.clone(), 13., 600., self.c("text.primary"))).probe(format!("cal-ask-{n}-title"));
        let (meta, tone) = match (&stand.waits, &stand.error) {
            _ if stand.busy => ("Sending your answer…".into(), "text.secondary"),
            (Some(w), _) => (self.waits(w), "warning.text"),
            (_, Some(why)) => (why.clone(), "warning.text"),
            _ => (meta, "text.secondary"),
        };
        // Why an answer did not go is read in full.
        let meta = if tone == "warning.text" { tx(meta, 12., 15., 400., self.c(tone), false) } else { cut(text(meta, 12., 400., self.c(tone))) }.probe(format!("cal-ask-{n}-meta"));
        // The stripe takes 3 of the 12 points at the left.
        let card = div()
            .debug_selector(move || format!("cal-ask-{n}"))
            .min_w_0()
            .pl(px(9.))
            .pr(px(12.))
            .py(px(10.))
            .rounded(px(6.))
            .bg(self.c("bg.sidebar"))
            .border_l(px(3.))
            .border_color(account_colour(self.t, self.p.book.accounts[c.account].color))
            .flex();
        match self.narrow {
            true => card.w_full().flex_col().gap(px(8.)).child(title).child(meta).child(buttons),
            false => card.flex_1().items_center().gap(px(12.)).child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(title).child(meta)).child(buttons),
        }
    }

    /// The invites with no answer.
    fn strip(&self, cx: &mut Context<MainView>) -> Option<AnyElement> {
        let (b, asks) = (&self.p.book, &self.p.drawn.asks);
        if asks.is_empty() {
            return None;
        }
        let side = if self.narrow { 1 } else { 2 };
        let seen = if self.a.more { asks.len() } else { side.min(asks.len()) };
        let rows: Vec<_> = asks[..seen].chunks(side).enumerate().map(|(r, row)| {
            div().flex().gap(px(12.)).children(row.iter().enumerate().map(|(i, (e, c))| self.card(r * side + i, &b.entries[*e], &b.entries[*e].copies[*c], cx)).collect::<Vec<_>>()).children((row.len() < side && r > 0).then(|| div().flex_1()))
        }).collect();
        let more = asks.get(seen).map(|(e, _)| {
            let e = &b.entries[*e];
            let day = b.day_of(e.start_ms).filter(|d| *d != self.p.today).map_or("today".into(), |d| b.days[d].date.strftime("%a").to_string());
            let label = format!("+ {} more: {}, {day}", asks.len() - seen, e.title);
            button("cal-more", label.clone())
                .w_full()
                .cursor_pointer()
                .child(cut(text(label, 12., 400., self.accent(AccentRole::Link))).probe("cal-more-label"))
                .on_click(on(cx, |a, _| a.show_all()))
        });
        let side = if self.narrow { 18. } else { 28. };
        let open = asks.iter().filter(|a| !live::waits(b, **a)).count();
        let heading = text(format!("NEEDS YOUR ANSWER · {open}"), 11., 600., self.c("warning.text")).probe("cal-asks");
        // Many invites scroll by themselves: the days stay in sight.
        let strip = div().id("cal-strip").debug_selector(|| "cal-strip".into()).flex_none().max_h(px(330.)).overflow_y_scroll().px(px(side)).pb(px(if self.narrow { 12. } else { 16. })).flex().flex_col().gap(px(8.));
        Some(strip.child(heading).children(rows).children(more).into_any_element())
    }

    fn list(&self, w: f32, tall: f32, cx: &mut Context<MainView>) -> AnyElement {
        let (p, l) = (self.p, &self.p.drawn.list);
        // Only the lines in sight, and some on each side. A scroll past the
        // end is put right after this is drawn, so its lines are drawn too.
        let high = l.height + LIST_TOP * 2.;
        let at = -f32::from(self.a.list.offset().y);
        let seen = l.within(at.min(high - tall) - LIST_TOP - 200., at - LIST_TOP + tall + 200.);
        let lines: Vec<_> = seen.map(|n| div().absolute().left_0().w_full().top(px(LIST_TOP + l.tops[n])).h(px(l.lines[n].height())).child(self.line(n, l.lines[n], cx))).collect();
        let fit = self.a.fit(p);
        let bar = p.panel.as_ref().map(|x| bar(self.t, x, p.now, cx));
        let list = div()
            .id("cal-list")
            .debug_selector(|| "cal-list".into())
            .role(Role::List)
            .aria_label("Agenda")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.a.list)
            .child(div().relative().w_full().h(px(high)).children(lines));
        // The first child is laid out first: the list is drawn as it left it.
        let room = canvas(move |b, _, _| fit(f32::from(b.size.height)), |_, _, _, _| ()).absolute().size_full();
        div()
            .w(px(w))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .when(!self.narrow, |d| d.border_r_1().border_color(self.c("border.subtle")))
            .children(bar)
            .child(div().relative().flex_1().min_h_0().w_full().child(room).child(list))
            .into_any_element()
    }

    fn line(&self, n: usize, line: Line, cx: &mut Context<MainView>) -> AnyElement {
        let (p, b) = (self.p, &self.p.book);
        let id = |part: &str| format!("cal-line-{n}-{part}");
        let faint = self.c("text.tertiary");
        match line {
            Line::Day(d) => {
                let date = b.days[d].date;
                let (name, sub) = match (self.near(d), away(p, d)) {
                    (Some(near), _) => (near.to_string(), date.strftime("%a %-d %b").to_string()),
                    (_, Some(away)) => {
                        let unread = if b.days[d].is_unread(p.shown) { " · not read yet" } else { "" };
                        (date.strftime("%A").to_string(), format!("{} · {away}{unread}", date.strftime("%-d %b")))
                    }
                    _ if d < p.today + 7 => (date.strftime("%A").to_string(), date.strftime("%-d %b").to_string()),
                    _ => (date.strftime("%a %-d %b").to_string(), String::new()),
                };
                let row = div().id(("cal-day", n)).role(Role::Heading).aria_label(date.strftime("%A %-d %B").to_string()).h_full().px(px(28.)).pt(px(12.)).flex().items_start().gap(px(8.));
                let tone = if d < p.today { faint } else { self.c("text.primary") };
                row.child(text(name, 12., 600., tone).probe(id("title"))).child(text(sub, 12., 400., faint).probe(id("sub"))).into_any_element()
            }
            Line::Now => {
                let red = self.c("critical.text");
                let row = div().h_full().px(px(28.)).flex().items_center().gap(px(8.));
                row.child(text(book::short_clock(p.now, &b.zone), 11., 600., red).probe("cal-now")).child(div().debug_selector(|| "cal-now-line".into()).flex_1().h(px(1.)).bg(red)).into_any_element()
            }
            Line::AllDay { day, item } => {
                let (i, e) = (&b.days[day].items[item], p.entry((day, item)));
                let selected = p.selected == Some((day, item));
                self.row(n, (day, item), e, &i.time, cx)
                    .child(text(i.time.clone(), 12., 400., self.c("text.secondary")).w(px(92.)).flex_none().probe(id("time")))
                    .child(self.chip(id("chip"), e, if selected { self.t.row_selected(true) } else { self.c("bg.row.hover") }).flex_1())
                    .into_any_element()
            }
            Line::Event { day, item, overlaps } => {
                let (i, e) = (&b.days[day].items[item], p.entry((day, item)));
                let (ev, over) = (e.copy(p.shown).event(), i.end_ms <= p.now);
                let waits = waits(p, e);
                let tag = match e.answer(p.shown) {
                    _ if waits.is_some() => waits.map(|w| (w, "warning.text")),
                    Some(Response::NeedsAction) => Some(("Needs answer".into(), "warning.text")),
                    Some(Response::Tentative) => Some(("Maybe".into(), "text.secondary")),
                    Some(Response::Declined) => Some(("Declined".into(), "text.secondary")),
                    _ => None,
                };
                let join = ev.join.as_ref().filter(|_| tag.is_none() && day == p.today && !over);
                let words = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(cut(text(e.title.clone(), 13., 500., if over { faint } else { self.c("text.primary") })).probe(id("title")))
                    .child(cut(text(book::about(ev, tag.is_some(), overlaps), 12., 400., faint)).probe(id("sub")));
                let stripe = id("stripe");
                self.row(n, (day, item), e, &i.time, cx)
                    .when(p.selected == Some((day, item)), |d| d.bg(self.t.row_selected(true)))
                    .child(text(i.time.clone(), 12., 400., if over { faint } else { self.c("text.secondary") }).w(px(92.)).flex_none().probe(id("time")))
                    .child(div().debug_selector(move || stripe.clone()).w(px(3.)).h(px(30.)).flex_none().rounded(px(2.)).bg(self.colour(e)))
                    .child(words)
                    .children(tag.map(|(l, c)| {
                        let sel = id("tag");
                        let label = text(l, 11., 500., self.c(c)).probe(id("tag-label"));
                        div().debug_selector(move || sel.clone()).flex_none().px(px(7.)).py(px(2.)).rounded(px(4.)).bg(self.c("bg.row.hover")).child(label)
                    }))
                    .children(join.map(|(service, url)| {
                        let url = url.clone();
                        button(id("join"), format!("Join {service}")).cursor_pointer().child(crate::icons::icon("video", 14., self.accent(AccentRole::Link))).on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            cx.open_url(&url)
                        })
                    }))
                    .into_any_element()
            }
        }
    }

    /// The row of an event, which a click chooses.
    fn row(&self, n: usize, at: (usize, usize), e: &Entry, time: &str, cx: &mut Context<MainView>) -> Stateful<Div> {
        let sel = format!("cal-line-{n}");
        div()
            .id(("cal-line", n))
            .debug_selector(move || sel.clone())
            .role(Role::ListItem)
            .aria_label(format!("{time}, {}", e.title))
            .aria_selected(self.p.selected == Some(at))
            .size_full()
            .px(px(28.))
            .flex()
            .items_center()
            .gap(px(12.))
            .on_click(on(cx, move |a, w| a.open(w, at)))
    }

    fn chip(&self, id: String, e: &Entry, bg: Hsla) -> Div {
        let sel = id.clone();
        let title = cut(text(e.title.clone(), 12., 500., self.c("text.primary"))).probe(format!("{id}-title"));
        div().debug_selector(move || sel.clone()).min_w_0().h(px(23.)).pl(px(5.)).pr(px(8.)).py(px(4.)).rounded(px(4.)).bg(bg).border_l(px(3.)).border_color(self.colour(e)).child(title)
    }

    fn grid(&self, w: f32, cx: &mut Context<MainView>) -> AnyElement {
        let (p, b, day) = (self.p, &self.p.book, &self.p.book.days[self.p.day]);
        let today = p.day == p.today;
        let faint = self.c("text.tertiary");
        let red = self.c("critical.text");
        let header = div()
            .flex_none()
            .h(px(33.))
            .pl(px(64.))
            .pt(px(10.))
            .flex()
            .items_start()
            .gap(px(8.))
            .child(text(day.date.strftime("%a %-d").to_string().to_uppercase(), 12., 600., if today { red } else if p.day < p.today { faint } else { self.c("text.primary") }).probe("cal-grid-title"))
            .children(self.near(p.day).map(str::to_string).or_else(|| away(p, p.day)).map(|n| text(n, 12., 400., faint).probe("cal-grid-sub")));
        let bands: Vec<_> = day.items.iter().enumerate().filter(|(_, i)| b.entries[i.entry].band && b.is_shown(i, p.shown)).collect();
        let band = (!bands.is_empty()).then(|| {
            let chips = bands.into_iter().map(|(n, i)| {
                let e = &b.entries[i.entry];
                let selected = p.selected == Some((p.day, n));
                let at = (p.day, n);
                div().id(("cal-band", n)).cursor_pointer().child(self.chip(format!("cal-band-{n}"), e, if selected { self.t.row_selected(true) } else { self.c("bg.row.hover") })).on_click(on(cx, move |a, w| a.open(w, at)))
            });
            // Three are in sight; more scroll.
            let chips = div().id("cal-bands").flex_1().min_w_0().max_h(px(77.)).overflow_y_scroll().flex().flex_col().gap(px(4.)).children(chips.collect::<Vec<_>>());
            let label = div().w(px(48.)).flex_none().pt(px(5.)).child(text("all-day", 11., 400., faint).probe("cal-band-label"));
            div().debug_selector(|| "cal-band".into()).flex_none().pt(px(6.)).pb(px(7.)).pl(px(8.)).pr(px(24.)).flex().items_start().gap(px(8.)).border_b_1().border_color(self.c("border.subtle")).child(label).child(chips)
        });
        let (left, wide) = (64., w - 112.);
        let hours = book::hours(day, &b.zone).into_iter().skip(1).enumerate().flat_map(|(n, (ms, name))| {
            let y = GRID_TOP + book::offset(day, ms, HOUR);
            let line = div().debug_selector(move || format!("cal-hour-line-{n}")).absolute().left(px(left)).w(px(wide)).top(px(y)).h(px(1.)).bg(self.c("border.subtle"));
            [line, div().absolute().left(px(12.)).top(px(y - 7.)).child(text(name, 11., 400., faint).probe(format!("cal-hour-{n}")))]
        });
        let blocks: Vec<_> = p.drawn.blocks.iter().map(|x| self.block(*x, left + 2., wide - 4., cx)).collect();
        let now = today.then(|| GRID_TOP + book::offset(day, p.now, HOUR)).into_iter().flat_map(|y| {
            [
                div().debug_selector(|| "cal-grid-now".into()).absolute().left(px(left - 4.)).w(px(wide + 4.)).top(px(y)).h(px(1.5)).bg(red),
                div().debug_selector(|| "cal-grid-dot".into()).absolute().left(px(left - 8.)).top(px(y - 3.5)).size(px(8.)).rounded_full().bg(red),
            ]
        });
        let high = GRID_TOP * 2. + book::offset(day, day.end_ms, HOUR);
        let scroll = div()
            .id("cal-grid")
            .debug_selector(|| "cal-grid".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.a.grid)
            .child(div().relative().w_full().h(px(high)).children(hours.collect::<Vec<_>>()).children(blocks).children(now));
        div().id("cal-day-grid").role(Role::Group).aria_label("Day").w(px(w)).h_full().flex().flex_col().child(header).children(band).child(scroll).into_any_element()
    }

    fn block(&self, x: book::Block, left: f32, wide: f32, cx: &mut Context<MainView>) -> Stateful<Div> {
        let (p, b, day) = (self.p, &self.p.book, &self.p.book.days[self.p.day]);
        let i = &day.items[x.item];
        let (e, at) = (&b.entries[i.entry], (p.day, x.item));
        let ev = e.copy(p.shown).event();
        let (selected, over) = (p.selected == Some(at), i.end_ms <= p.now);
        let asked = e.answer(p.shown) == Some(Response::NeedsAction);
        let y = |ms| GRID_TOP + book::offset(day, ms, HOUR);
        let high = y(i.end_ms.max(i.start_ms + book::SHORTEST)) - y(i.start_ms) - 2.;
        let each = (wide - 4. * (x.columns - 1) as f32) / x.columns as f32;
        let fg = self.c(if over { "text.tertiary" } else { "text.primary" });
        let note = block_note(p, e);
        let mut title = e.title.to_string();
        let mut sub = None;
        if high >= 35. {
            let parts = [Some(i.time.to_string()), book::at_short(ev).map(str::to_string), note];
            sub = Some(parts.into_iter().flatten().collect::<Vec<_>>().join(" · "));
        } else {
            title = format!("{title} · {}", if e.start_ms < day.start_ms { i.time.to_string() } else { book::short_clock(i.start_ms, &b.zone) });
            if let Some(n) = note {
                title = format!("{title} · {n}");
            }
        }
        let n = x.item;
        let d = div()
            .id(("cal-block", n))
            .debug_selector(move || format!("cal-block-{n}"))
            .role(Role::Button)
            .aria_label(format!("{}, {}", i.time, e.title))
            .aria_selected(selected)
            .absolute()
            .left(px(left + (each + 4.) * x.column as f32))
            .w(px(each))
            .top(px(y(i.start_ms) + 1.))
            .h(px(high))
            .overflow_hidden()
            .rounded(px(5.))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(px(1.));
        let d = match asked {
            true => d.px(px(7.)).pt(px(2.)).border_1().border_color(self.c("warning.text")).bg(if selected { self.t.row_selected(true) } else { self.c("bg.window") }),
            false => d.pl(px(5.)).pr(px(8.)).pt(px(3.)).border_l(px(3.)).border_color(self.colour(e)).bg(if selected { self.t.row_selected(true) } else { self.c("bg.row.hover") }),
        };
        d.child(cut(text(title, 12., 600., fg)).flex_none().probe(format!("cal-block-{n}-title")))
            .children(sub.map(|s| cut(text(s, 11., 400., self.c("text.secondary"))).flex_none().probe(format!("cal-block-{n}-sub"))))
            .on_click(on(cx, move |a, w| a.open(w, at)))
    }
}

/// A state in words, as the full panel and as the bar have it.
pub struct Words {
    kicker: &'static str,
    icon: &'static str,
    /// A colour of the theme; `None` is the accent's.
    colour: Option<&'static str>,
    pub title: String,
    pub body: String,
    /// The bar's two lines.
    pub short: String,
    pub detail: Option<String>,
}

fn sentences(all: impl IntoIterator<Item = Option<String>>) -> String {
    all.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

pub fn words(p: &Panel, now: i64) -> Words {
    let zone = invite::desk().borrow().zone();
    let as_of = |ms: &Option<i64>| ms.map(|ms| book::as_of(ms, now, &zone));
    let clock = |ms: i64| book::as_of(ms, now, &zone);
    // `at 10:11 am`, but `yesterday, 10:11 am`.
    let tried_at = |ms: i64| if book::date(ms, &zone) == book::date(now, &zone) { format!("at {}", clock(ms)) } else { clock(ms) };
    let tried = |a: &Attempt| a.tried.map(|t| format!("Tried again {}.", tried_at(t)));
    match p {
        Panel::Empty { names: n } => {
            let on = if n.is_empty() { String::new() } else { format!(" on {}", names(n, "or")) };
            let title = format!("Nothing in the next {} days", DAYS - 1);
            let body = format!("No events{on}. Invites that need an answer still show here when they arrive.");
            Words { kicker: "EMPTY", icon: "calendar-check-2", colour: Some("success.text"), short: title.clone(), title, body, detail: None }
        }
        Panel::Loading { name, fetched, others } => {
            let got = format!("Fetched {}.", plural(*fetched, "event").to_lowercase());
            let title = format!("Loading {name}'s calendar…");
            let body = sentences([Some(got.clone()), others.then(|| "The other accounts are already shown.".into())]);
            Words { kicker: "LOADING", icon: "loader", colour: Some("text.secondary"), short: title.clone(), title, body, detail: Some(got) }
        }
        Panel::Offline { as_of: at, waiting, attempt } => {
            let seen = as_of(at).map_or("Fini has no events to show yet.".into(), |t| format!("Showing events as of {t}."));
            let kept = format!("Answers you give are kept and sent when you reconnect{}", if *waiting > 0 { format!(": {waiting} waiting.") } else { ".".into() });
            let queue = (*waiting > 0).then(|| format!("{} waiting.", plural(*waiting, "answer")));
            let detail = sentences([queue, tried(attempt)]);
            Words {
                kicker: "OFFLINE",
                icon: "wifi-off",
                colour: Some("warning.text"),
                title: "You're offline".into(),
                body: sentences([Some(seen), Some(kept), tried(attempt)]),
                short: as_of(at).map_or("You're offline".into(), |t| format!("You're offline · events as of {t}")),
                detail: (!detail.is_empty()).then_some(detail),
            }
        }
        Panel::Failed { name, why, as_of: at, attempt } => {
            let title = format!("Couldn't read {name}'s calendar");
            let why = match attempt.next {
                Some(t) => format!("Google asked Fini to wait. Fini tries again at {}.", clock(t)),
                None => sentences([Some(why.clone()), tried(attempt)]),
            };
            let body = sentences([Some(why), as_of(at).map(|t| format!("Showing events as of {t}."))]);
            Words { kicker: "NOT UPDATED", icon: "circle-alert", colour: Some("warning.text"), short: title.clone(), title, detail: Some(body.clone()), body }
        }
        Panel::Connect { name, connected, .. } => {
            let on = (!connected.is_empty()).then(|| format!("{} {} connected.", names(connected, "and"), if connected.len() == 1 { "is" } else { "are" }));
            Words {
                kicker: "NOT CONNECTED",
                icon: "calendar-plus",
                colour: None,
                title: format!("Show {name}'s calendar?"),
                body: sentences([Some("Google asks once to let Fini see events and set your answers.".into()), on]),
                short: format!("{name}'s calendar isn't connected"),
                // What Hide changes is a setting: say where it is.
                detail: Some("Hide turns it off in Settings › Calendar.".into()),
            }
        }
    }
}

/// What can be done about a state. `small` is the bar's size.
fn buttons(t: &Theme, p: &Panel, small: bool, cx: &mut Context<MainView>) -> Vec<Stateful<Div>> {
    let push = |id: &'static str, label: String, main: bool| {
        let (bg, fg) = if main { (t.accent_hsla(AccentRole::DefaultButton), t.hsla("accent.on")) } else { (t.hsla("bg.row.hover"), t.hsla("text.primary")) };
        let (x, y, size) = if small { (10., 4., 12.) } else { (12., 5., 13.) };
        button(id, label.clone()).px(px(x)).py(px(y)).rounded(px(6.)).bg(bg).child(text(label, size, 600., fg).probe(format!("{id}-label")))
    };
    match p {
        // Fini tries by itself when Google lets it.
        Panel::Failed { attempt: Attempt { next: Some(_), .. }, .. } => vec![],
        Panel::Offline { attempt, .. } | Panel::Failed { attempt, .. } if attempt.trying => vec![push("cal-trying", "Trying…".into(), false).opacity(0.6)],
        Panel::Offline { .. } | Panel::Failed { .. } => vec![push("cal-retry", "Retry".into(), false).cursor_pointer().on_click(cx.listener(|_, _, _, cx| {
            live::retry();
            cx.notify();
        }))],
        Panel::Connect { account, name, .. } => {
            let (a, b) = (account.clone(), account.clone());
            vec![
                push("cal-connect", "Connect".into(), true).cursor_pointer().on_click(cx.listener(move |v, _, _, cx| connect(v, &a, cx))),
                push("cal-hide", if small { "Hide".into() } else { format!("Hide {name}") }, false).cursor_pointer().on_click(cx.listener(move |v, _, window, cx| {
                    v.model.shared.borrow_mut().settings.calendar.accounts.insert(b.to_string(), false);
                    v.after_change(window, cx);
                })),
            ]
        }
        _ => vec![],
    }
}

fn colour(t: &Theme, w: &Words) -> Hsla {
    w.colour.map_or_else(|| t.accent_hsla(AccentRole::Link), |c| t.hsla(c))
}

/// A state above the events there are: one line, or more for a longer reason.
fn bar(t: &Theme, p: &Panel, now: i64, cx: &mut Context<MainView>) -> Div {
    let w = words(p, now);
    let line = |s: String, size: f32, weight: f32, c: &str, id: &str| tx(s, size, 16., weight, t.hsla(c), false).w_full().probe(id);
    let said = div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(line(w.short.clone(), 12.5, 500., "text.primary", "cal-bar-title")).children(w.detail.clone().map(|d| line(d, 12., 400., "text.secondary", "cal-bar-detail")));
    div()
        .debug_selector(|| "cal-bar".into())
        .flex_none()
        .w_full()
        .min_h(px(40.))
        .px(px(28.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .bg(t.hsla("bg.sidebar"))
        .border_b_1()
        .border_color(t.hsla("border.subtle"))
        .child(crate::icons::icon(w.icon, 16., colour(t, &w)))
        .child(said)
        .child(div().flex_none().flex().gap(px(6.)).children(buttons(t, p, true, cx)))
}

/// A state's panel, in the middle of the room it has.
pub fn panel(t: &Theme, p: &Panel, now: i64, cx: &mut Context<MainView>) -> AnyElement {
    let w = words(p, now);
    let buttons = buttons(t, p, false, cx);
    let note = matches!(p, Panel::Connect { .. }).then(|| {
        let line = text("A hidden calendar is turned on again in Settings › Calendar.", 11., 400., t.hsla("text.tertiary")).probe("cal-hide-note");
        div().absolute().bottom(px(12.)).left_0().w_full().flex().justify_center().child(line)
    });
    div()
        .debug_selector(|| "cal-panel".into())
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(text(w.kicker, 11., 600., t.hsla("text.tertiary")).probe("cal-panel-kicker"))
        .child(div().debug_selector(|| "cal-panel-icon".into()).child(crate::icons::icon(w.icon, 32., colour(t, &w))))
        .child(text(w.title, 17., 600., t.hsla("text.primary")).probe("cal-panel-title"))
        .child(tx(w.body, 13., 20., 400., t.hsla("text.secondary"), false).w(px(300.)).text_center().probe("cal-panel-body"))
        .children((!buttons.is_empty()).then(|| div().flex().gap(px(8.)).pt(px(6.)).children(buttons)))
        .children(note)
        .into_any_element()
}

/// Connect: Fini says what it asks for, then Google asks (REQ-PRV-31).
fn connect(v: &mut MainView, account: &AccountId, cx: &mut Context<MainView>) {
    invite::desk().borrow_mut().ask_to_show(account);
    show_sheet(&mut v.model, true);
    kick(&v.model.shared.clone(), cx);
    cx.notify();
}

/// Open the view at an event of the sidebar's row.
pub fn open_next(v: &mut MainView, entry: usize, window: &mut Window, cx: &mut Context<MainView>) {
    v.model.go(View::Calendar);
    crate::areas::with_area(&mut v.model, |a: &mut CalendarArea, w| a.show(w, entry));
    v.after_change(window, cx);
}
