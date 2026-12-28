//! A month in whole weeks and a full day's card (frames "Calendar — Month" and
//! "Week and Month States"), and Week and Month in a narrow window.

use super::{block_note, button, cut, on, text, Draw};
use crate::calendar::area::{CalendarArea, Mode};
use crate::calendar::book::{self, Entry, Item};
use crate::theme::AccentRole;
use crate::views::main::MainView;
use crate::views::probe::Probe;
use accesskit::Role;
use fini_provider::calendar::Response;
use gpui::prelude::*;
use gpui::{canvas, div, px, AnyElement, Context, Div, Pixels, Size, Stateful};

/// The weekdays' names.
const NAMES: f32 = 30.;
/// Above a day's first event: the space at the top and the day's number.
const NUMBER: f32 = 28.;
/// An event, with the space above it.
const LINE: f32 = 24.;
/// The day's card.
const CARD: f32 = 360.;
const CARD_ROW: f32 = 32.;
/// The card without its events.
const CARD_REST: f32 = 75.;

/// Today's card by itself, for the board of the frame "Week and Month States".
pub fn todays_card(v: &MainView, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let t = v.theme();
    let a = crate::areas::area_ref::<CalendarArea>(&v.model)?;
    let p = a.page(&v.model).filter(|p| p.mode == Mode::Month)?;
    let tall = CARD_REST + CARD_ROW * p.drawn.month.cells[p.today - p.week.start].len() as f32;
    Some(Draw { t: &t, p: &p, a, narrow: false }.day_card(p.today, tall, cx).into_any_element())
}

impl Draw<'_> {
    pub(super) fn month(&self, w: f32, cx: &mut Context<MainView>) -> AnyElement {
        let view = cx.entity().downgrade();
        // How many events a day shows depends on the room there is, which is
        // known when this is placed. The days are made then, so that no frame
        // has them for another size.
        let days = canvas(
            move |at, window, cx| {
                let days = view.update(cx, |v, cx| {
                    let t = v.theme();
                    let a = crate::areas::area_ref::<CalendarArea>(&v.model)?;
                    let p = a.page(&v.model).filter(|p| p.mode == Mode::Month)?;
                    Some(Draw { t: &t, p: &p, a, narrow: false }.days(at.size, cx))
                });
                let mut days = days.ok().flatten()?;
                days.layout_as_root(at.size.into(), window, cx);
                days.prepaint_at(at.origin, window, cx);
                Some(days)
            },
            |_, days, window, cx| {
                if let Some(mut days) = days {
                    days.paint(window, cx);
                }
            },
        );
        let bar = self.p.panel.as_ref().map(|x| super::bar(self.t, x, self.p.now, cx));
        let names = div().relative().flex_none().w_full().h(px(NAMES)).children(self.weekdays().into_iter().enumerate().map(|(n, name)| div().absolute().left(px(w / 7. * n as f32 + 12.)).top(px(9.)).child(name)));
        div().id("cal-month").debug_selector(|| "cal-month".into()).role(Role::Group).aria_label("Month").w(px(w)).h_full().flex().flex_col().children(bar).child(names).child(days.flex_1().min_h_0().w_full()).into_any_element()
    }

    fn weekdays(&self) -> Vec<Div> {
        let p = self.p;
        let of_today = p.week.contains(&p.today).then(|| p.today % 7);
        let name = |(n, d): (usize, usize)| text(p.book.days[d].date.strftime("%a").to_string(), 11., 600., self.c(if of_today == Some(n) { "critical.text" } else { "text.tertiary" })).probe(format!("cal-weekday-{n}"));
        p.week.clone().take(7).enumerate().map(name).collect()
    }

    /// The weeks in the room there is, and the open card over them.
    fn days(&self, room: Size<Pixels>, cx: &mut Context<MainView>) -> AnyElement {
        let (w, h) = (f32::from(room.width), f32::from(room.height));
        let weeks = (self.p.week.len() / 7).max(1);
        // A very low window scrolls rather than hide that there are events.
        let high = (h / weeks as f32).max(NUMBER + LINE);
        let lines = ((high - NUMBER) / LINE).floor() as usize;
        self.a.set_lines(lines);
        let wide = w / 7.;
        let cells: Vec<_> = (0..self.p.week.len()).map(|n| self.day(n, lines, cx).left(px(wide * (n % 7) as f32)).top(px(high * (n / 7) as f32)).w(px(wide)).h(px(high))).collect();
        let grid = div().id("cal-month-days").size_full().overflow_y_scroll().child(div().relative().w_full().h(px(high * weeks as f32)).children(cells));
        let card = self.p.card.map(|d| {
            let n = d - self.p.week.start;
            let tall = (CARD_REST + CARD_ROW * self.p.drawn.month.cells[n].len() as f32).min(h - 16.);
            let left = (wide * (n % 7) as f32).min(w - CARD - 8.).max(8.);
            let top = (high * (n / 7) as f32).min(h - tall - 8.).max(8.);
            // What lies under it takes no click while it is open.
            let under = div().id("cal-card-under").absolute().top_0().left_0().size_full().occlude();
            [under.into_any_element(), self.day_card(d, tall, cx).left(px(left)).top(px(top)).into_any_element()]
        });
        div().relative().size_full().child(grid).children(card.into_iter().flatten()).into_any_element()
    }

    /// The number of a day on screen, with its month where that is another.
    fn number(&self, d: usize) -> String {
        let (p, date) = (self.p, self.p.book.days[d].date);
        let named = self.of_another(d) && (d == p.week.start || date.day() == 1);
        date.strftime(if named { "%-d %b" } else { "%-d" }).to_string()
    }

    fn of_another(&self, d: usize) -> bool {
        self.p.month.is_some_and(|m| self.p.book.days[m].date.first_of_month() != self.p.book.days[d].date.first_of_month())
    }

    /// `Thursday 24 December, 2 events`
    fn said(&self, d: usize) -> String {
        let (p, day) = (self.p, &self.p.book.days[d]);
        let n = day.items.iter().filter(|i| p.book.is_shown(i, p.shown)).count();
        let what = if day.is_unread(p.shown) { "not read yet".into() } else { super::plural(n, "event").to_lowercase() };
        format!("{}, {what}", day.date.strftime("%A %-d %B"))
    }

    fn day(&self, n: usize, lines: usize, cx: &mut Context<MainView>) -> Div {
        let p = self.p;
        let d = p.week.start + n;
        let day = &p.book.days[d];
        let another = self.of_another(d);
        let unread = !day.outside && day.is_unread(p.shown);
        let number = match d == p.today {
            true => div().w(px(26.)).h(px(20.)).rounded(px(11.)).bg(self.c("critical.text")).flex().items_center().justify_center().child(text(self.number(d), 12., 600., self.c("bg.window")).probe(format!("cal-month-number-{n}"))),
            false => div().pl(px(6.)).child(text(self.number(d), 12., 600., self.c(if d < p.today || another { "text.tertiary" } else { "text.primary" })).probe(format!("cal-month-number-{n}"))),
        };
        let number = match day.outside {
            true => number.into_any_element(),
            false => button(format!("cal-month-day-{n}"), self.said(d)).cursor_pointer().child(number).on_click(on(cx, move |a, w| a.open_day(w, d))).into_any_element(),
        };
        // It must not look free.
        let unknown = unread.then(|| cut(text("Not read yet", 11., 400., self.c("text.tertiary"))).probe(format!("cal-month-unread-{n}")));
        let (seen, more) = book::in_cell(&p.drawn.month.cells[n], lines);
        let items: Vec<_> = seen.iter().map(|i| self.month_event(d, *i, cx)).collect();
        let more = (more > 0).then(|| {
            button(format!("cal-month-more-{n}"), format!("{more} more on {}", day.date.strftime("%-d %B")))
                .h(px(LINE - 2.))
                .px(px(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .child(text(format!("+ {more} more"), 12., 500., self.accent(AccentRole::Link)).probe(format!("cal-month-more-label-{n}")))
                .on_click(on(cx, move |a, w| a.open_card(w, d)))
        });
        let line = self.c("border.subtle");
        div()
            .debug_selector(move || format!("cal-month-cell-{n}"))
            .absolute()
            .bg(self.c(if another || day.outside || unread { "bg.sidebar" } else { "bg.window" }))
            .border_t_1()
            .when(n % 7 > 0, |x| x.border_l_1())
            .border_color(line)
            .pt(px(5.))
            .px(px(if n % 7 > 0 { 5. } else { 6. }))
            .pr(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .overflow_hidden()
            .child(div().flex_none().h(px(22.)).w_full().flex().items_center().gap(px(8.)).child(number).children(unknown))
            .children(items)
            .children(more)
    }

    /// `9:00`, or nothing on the later days of an event that began before.
    fn at(&self, e: &Entry, i: &Item) -> Option<String> {
        (!e.band && e.start_ms == i.start_ms).then(|| book::short_clock(i.start_ms, &self.p.book.zone))
    }

    /// Its day, time and title, and what it needs.
    fn event_said(&self, d: usize, i: &Item, e: &Entry) -> String {
        [Some(self.p.book.days[d].date.strftime("%-d %B").to_string()), Some(i.time.to_string()), Some(e.title.to_string()), block_note(self.p, e)].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    fn month_event(&self, d: usize, item: usize, cx: &mut Context<MainView>) -> Stateful<Div> {
        let p = self.p;
        let (at, i) = ((d, item), &p.book.days[d].items[item]);
        let e = &p.book.entries[i.entry];
        let (selected, over) = (self.chosen(at), i.end_ms <= p.now);
        let asked = e.answer(p.shown) == Some(Response::NeedsAction);
        let id = format!("cal-month-event-{d}-{item}");
        let title = cut(text(e.title.clone(), 12., 500., self.c(if over { "text.tertiary" } else { "text.primary" }))).probe(format!("{id}-title"));
        let time = self.at(e, i).map(|s| text(s, 11., 400., self.c("text.tertiary")).flex_none().probe(format!("{id}-time")));
        let stripe = || div().flex_none().w(px(3.)).h(px(12.)).rounded(px(1.)).bg(self.colour(e));
        let row = button(id, self.event_said(d, i, e)).aria_selected(selected).w_full().h(px(LINE - 2.)).rounded(px(4.)).flex().items_center().gap(px(6.)).cursor_pointer();
        let row = if selected { row.bg(self.t.row_selected(true)) } else if e.band { row.bg(self.c("bg.row.hover")) } else { row };
        let row = match (asked, e.band) {
            (true, _) => row.px(px(5.)).border_1().border_color(self.c("warning.text")),
            (_, true) => row.pl(px(5.)).pr(px(8.)).border_l(px(3.)).border_color(self.colour(e)),
            _ => row.pl(px(6.)).pr(px(2.)).child(stripe()),
        };
        row.children(time).child(title).on_click(on(cx, move |a, w| a.open(w, at)))
    }

    fn day_card(&self, d: usize, tall: f32, cx: &mut Context<MainView>) -> Stateful<Div> {
        let (p, day) = (self.p, &self.p.book.days[d]);
        let rows = p.drawn.month.cells[d - p.week.start].iter().map(|n| {
            let (at, i) = ((d, *n), &day.items[*n]);
            let e = &p.book.entries[i.entry];
            let id = format!("cal-card-event-{n}");
            let time = if e.band { "All day".into() } else { self.at(e, i).unwrap_or_else(|| "…".into()) };
            let needs = (e.answer(p.shown) == Some(Response::NeedsAction)).then(|| text("Needs answer", 12., 500., self.c("warning.text")).flex_none().probe(format!("{id}-needs")));
            button(id.clone(), self.event_said(d, i, e))
                .aria_selected(self.chosen(at))
                .w_full()
                .h(px(CARD_ROW))
                .px(px(16.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .when(self.chosen(at), |x| x.bg(self.t.row_selected(true)))
                .child(text(time, 12., 400., self.c("text.secondary")).w(px(44.)).flex_none().probe(format!("{id}-time")))
                .child(div().flex_none().w(px(3.)).h(px(18.)).rounded(px(1.)).bg(self.colour(e)))
                .child(cut(text(e.title.clone(), 13., 500., self.c(if i.end_ms <= p.now { "text.tertiary" } else { "text.primary" }))).flex_1().probe(format!("{id}-title")))
                .children(needs)
                .on_click(on(cx, move |a, w| a.open(w, at)))
        });
        let rows: Vec<_> = rows.collect();
        let name = day.date.strftime("%A %-d %B").to_string();
        let head = div()
            .flex_none()
            .px(px(16.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(cut(text(name.clone(), 15., 600., self.c("text.primary"))).flex_1().probe("cal-card-title"))
            .child(button("cal-card-close", "Close").cursor_pointer().child(crate::icons::icon("x", 14., self.c("text.secondary"))).on_click(on(cx, |a, _| { a.close_card(); })));
        let foot = div().flex_none().px(px(16.)).pt(px(8.)).pb(px(2.)).child(
            button("cal-card-agenda", format!("Open {name} in Agenda")).cursor_pointer().child(text("Open this day in Agenda", 12., 500., self.accent(AccentRole::Link)).probe("cal-card-agenda-label")).on_click(on(cx, move |a, w| a.open_day(w, d))),
        );
        div()
            .id("cal-card")
            .debug_selector(|| "cal-card".into())
            .role(Role::Dialog)
            .aria_label(name)
            .absolute()
            .occlude()
            .w(px(CARD))
            .h(px(tall))
            .pt(px(13.))
            .pb(px(9.))
            .rounded(px(10.))
            .border_1()
            .border_color(self.c("border.subtle"))
            .bg(self.c("bg.window"))
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|v, _, window, cx| {
                crate::areas::with_area(&mut v.model, |a: &mut CalendarArea, _| a.close_card());
                v.after_change(window, cx);
            }))
            .child(head)
            .child(div().id("cal-card-events").flex_1().min_h_0().overflow_y_scroll().children(rows))
            .child(foot)
    }

    /// In a narrow window: the days with a dot for each account that has events
    /// on them, and the chosen day's events below.
    pub(super) fn dots(&self, w: f32, tall: f32, cx: &mut Context<MainView>) -> AnyElement {
        let p = self.p;
        let high = if p.mode == Mode::Month { 42. } else { 44. };
        let day = |d: usize, cx: &mut Context<MainView>| {
            let (n, day) = (d - p.week.start, &p.book.days[d]);
            let mut accounts: Vec<usize> = vec![];
            for i in day.items.iter().filter(|i| p.book.is_shown(i, p.shown)) {
                let a = p.book.entries[i.entry].copy(p.shown).account;
                if !accounts.contains(&a) {
                    accounts.push(a);
                }
            }
            let unread = !day.outside && day.is_unread(p.shown);
            let (weight, ink) = if d == p.today { (600., "bg.window") } else if d < p.today || day.outside || self.of_another(d) { (500., "text.tertiary") } else { (500., "text.primary") };
            let mark = div()
                .debug_selector(move || format!("cal-dots-mark-{n}"))
                .w(px(26.))
                .h(px(22.))
                .rounded(px(11.))
                .flex()
                .items_center()
                .justify_center()
                // The day whose events are listed.
                .when(d == p.day, |x| x.bg(self.t.row_selected(true)))
                .when(d == p.today, |x| x.bg(self.c("critical.text")))
                .child(text(day.date.strftime("%-d").to_string(), 12.5, weight, self.c(ink)).probe(format!("cal-dots-number-{n}")));
            let dots = accounts.into_iter().map(|a| div().size(px(5.)).rounded_full().bg(super::account_colour(self.t, p.book.accounts[a].color)));
            let dots = div().debug_selector(move || format!("cal-dots-of-{n}")).h(px(6.)).flex().items_center().gap(px(3.)).children(dots).when(unread, |x| x.child(text("?", 9., 600., self.c("text.tertiary")).probe(format!("cal-dots-unread-{n}"))));
            button(format!("cal-dots-day-{n}"), self.said(d))
                .aria_selected(d == p.day)
                .flex_1()
                .h(px(high))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .child(mark)
                .child(dots)
                .when(!day.outside, |x| x.cursor_pointer().on_click(on(cx, move |a, w| a.list_day(w, d))))
        };
        let weeks: Vec<_> = p.week.clone().step_by(7).map(|from| div().w_full().px(px(14.)).flex().children((from..from + 7).map(|d| day(d, cx)).collect::<Vec<_>>())).collect();
        let names = div().w_full().px(px(14.)).pt(px(8.)).flex().children(self.weekdays().into_iter().map(|n| div().flex_1().flex().justify_center().child(n)));
        let strip = div().debug_selector(|| "cal-dots".into()).flex_none().w_full().pb(px(6.)).border_b_1().border_color(self.c("border.subtle")).flex().flex_col().child(names).children(weeks);
        let chosen = &p.book.days[p.day];
        let said = if chosen.is_unread(p.shown) { Some("Not read yet") } else { (!p.drawn.list.lines.iter().any(|l| l.item().is_some())).then_some("No events") };
        let said = said.map(|s| div().flex_none().px(px(28.)).pt(px(12.)).child(text(s, 12., 400., self.c("text.tertiary")).probe("cal-dots-said")));
        div().w(px(w)).h_full().flex().flex_col().child(strip).children(said).child(div().flex_1().min_h_0().w_full().child(self.list(w, tall, cx))).into_any_element()
    }
}
