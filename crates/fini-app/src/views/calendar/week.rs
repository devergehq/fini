//! Seven days beside each other (frame "Calendar — Week").

use super::{block_note, cut, near, on, text, Draw};
use crate::calendar::answers;
use crate::calendar::area::{GRID_TOP, WEEK_HOUR};
use crate::calendar::book::{self, Band, Block};
use crate::views::main::MainView;
use crate::views::probe::Probe;
use crate::views::reader::tx;
use accesskit::Role;
use fini_provider::calendar::Response;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, Div, Stateful};

/// The hours' names stand here.
const GUTTER: f32 = 64.;
/// The days' names.
const NAMES: f32 = 39.;
/// An all-day event, and the space under it.
const LANE: f32 = 27.;
/// So many are in sight; more scroll.
const LANES: usize = 3;

impl Draw<'_> {
    pub(super) fn week(&self, w: f32, cx: &mut Context<MainView>) -> AnyElement {
        let (p, b, week) = (self.p, &self.p.book, &self.p.drawn.week);
        let wide = (w - GUTTER) / 7.;
        let left = |column: usize| GUTTER + wide * column as f32;
        let (faint, red, line) = (self.c("text.tertiary"), self.c("critical.text"), self.c("border.subtle"));

        // A day Fini knows nothing of must not look free.
        let unknown = |d: usize| b.days[d].outside || b.days[d].is_unread(p.shown);
        let shades = p.week.clone().enumerate().filter(|(_, d)| unknown(*d)).map(|(n, _)| div().debug_selector(move || format!("cal-week-unknown-{n}")).absolute().top_0().h_full().left(px(left(n))).w(px(wide)).bg(self.c("bg.sidebar")));
        let edges = (1..7).map(|n| div().absolute().top_0().h_full().left(px(left(n))).w(px(1.)).bg(line));
        let names = p.week.clone().enumerate().map(|(n, d)| {
            let day = &b.days[d];
            let colour = if d == p.today { red } else if d < p.today || day.outside { faint } else { self.c("text.primary") };
            let sub = if day.outside { None } else if day.is_unread(p.shown) { Some("Not read yet") } else { near(p, d).filter(|_| d == p.today) };
            let said = [Some(day.date.strftime("%A %-d %B").to_string()), sub.map(str::to_string)].into_iter().flatten().collect::<Vec<_>>().join(", ");
            div()
                .id(("cal-week-day", n))
                .debug_selector(move || format!("cal-week-day-{n}"))
                .role(if day.outside { Role::Heading } else { Role::Button })
                .aria_label(said)
                .absolute()
                .left(px(left(n)))
                .w(px(wide))
                .top_0()
                .h(px(33.))
                .pl(px(8.))
                .pr(px(4.))
                .pt(px(11.))
                .flex()
                .items_start()
                .gap(px(8.))
                .overflow_hidden()
                .child(text(day.date.strftime("%a %-d").to_string().to_uppercase(), 12., 600., colour).flex_none().probe(format!("cal-week-name-{n}")))
                .children(sub.map(|s| cut(text(s, 12., 400., faint)).probe(format!("cal-week-sub-{n}"))))
                .when(!day.outside, |x| x.cursor_pointer().on_click(on(cx, move |a, w| a.open_day(w, d))))
        });
        let names: Vec<_> = names.collect();

        let lanes = week.lanes();
        let bands: Vec<_> = week.bands.iter().map(|x| self.week_band(*x, left(x.from) - GUTTER, wide, cx)).collect();
        let bands = (lanes > 0).then(|| {
            let all = div().relative().w_full().h(px(lanes as f32 * LANE)).children(bands);
            let room = div().id("cal-week-bands").debug_selector(|| "cal-week-bands".into()).absolute().top(px(NAMES)).left(px(GUTTER)).w(px(w - GUTTER)).h(px(lanes.min(LANES) as f32 * LANE)).overflow_y_scroll().child(all);
            [room.into_any_element(), div().absolute().left(px(8.)).top(px(NAMES + 5.)).child(text("all-day", 11., 400., faint).probe("cal-week-band-label")).into_any_element()]
        });
        let top = if lanes == 0 { 33. } else { NAMES + lanes.min(LANES) as f32 * LANE + 3. };
        let head = div().relative().flex_none().w_full().h(px(top)).border_b_1().border_color(line).children(names).children(bands.into_iter().flatten());

        let at = |d: usize, ms: i64| GRID_TOP + book::by_clock(&b.days[d], ms, &b.zone, WEEK_HOUR);
        let now = p.week.contains(&p.today).then(|| (p.today - p.week.start, at(p.today, p.now)));
        let hours = (1..24).enumerate().flat_map(|(n, h)| {
            let name = format!("{} {}", if h == 12 { 12 } else { h % 12 }, if h < 12 { "am" } else { "pm" });
            let y = GRID_TOP + h as f32 * WEEK_HOUR;
            let mark = div().debug_selector(move || format!("cal-week-hour-line-{n}")).absolute().left(px(GUTTER)).w(px(w - GUTTER)).top(px(y)).h(px(1.)).bg(line);
            // The time now stands where the name would.
            let free = now.is_none_or(|(_, at)| (at - y).abs() >= 12.);
            [Some(mark), free.then(|| div().absolute().left(px(12.)).top(px(y - 7.)).child(text(name, 11., 400., faint).probe(format!("cal-week-hour-{n}"))))]
        });
        let hours: Vec<_> = hours.flatten().collect();
        let blocks: Vec<_> = p.week.clone().zip(&week.blocks).enumerate().flat_map(|(n, (d, all))| all.iter().map(move |x| (n, d, *x))).collect();
        let blocks: Vec<_> = blocks.into_iter().map(|(n, d, x)| self.week_block(d, x, left(n) + 4., wide - 8., cx)).collect();
        let mark = now.into_iter().flat_map(|(n, y)| {
            [
                div().debug_selector(|| "cal-week-now".into()).absolute().left(px(left(n))).w(px(wide)).top(px(y)).h(px(1.5)).bg(red),
                div().absolute().left(px(left(n) - 4.)).top(px(y - 3.5)).size(px(8.)).rounded_full().bg(red),
                div().absolute().left(px(12.)).top(px(y - 7.)).child(text(book::short_clock(p.now, &b.zone), 11., 600., red).probe("cal-week-now-time")),
            ]
        });
        let scroll = div()
            .id("cal-week")
            .debug_selector(|| "cal-week".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.a.week)
            .child(div().relative().w_full().h(px(GRID_TOP * 2. + 24. * WEEK_HOUR)).children(hours).children(blocks).children(mark));
        let bar = p.panel.as_ref().map(|x| super::bar(self.t, x, p.now, cx));
        let days = div().relative().flex_1().min_h_0().w_full().children(shades).children(edges).child(div().size_full().flex().flex_col().child(head).child(scroll));
        div().id("cal-week-grid").role(Role::Group).aria_label("Week").w(px(w)).h_full().flex().flex_col().children(bar).child(days).into_any_element()
    }

    /// Whether it is the chosen event: on each of its days.
    pub(super) fn chosen(&self, at: (usize, usize)) -> bool {
        let item = |(d, i): (usize, usize)| self.p.book.days[d].items[i].entry;
        self.p.selected.is_some_and(|s| item(s) == item(at))
    }

    fn week_band(&self, x: Band, left: f32, wide: f32, cx: &mut Context<MainView>) -> Stateful<Div> {
        let e = self.p.entry(x.at);
        let (days, at) = ((x.to - x.from + 1) as f32, x.at);
        let bg = if self.chosen(at) { self.t.row_selected(true) } else { self.c("bg.row.hover") };
        let id = format!("cal-week-band-{}-{}", x.from, x.lane);
        div()
            .id(("cal-week-band", x.from * 100 + x.lane))
            .role(Role::Button)
            .aria_label(format!("All day, {}", e.title))
            .absolute()
            .left(px(left + 4.))
            .w(px(wide * days - 8.))
            .top(px(x.lane as f32 * LANE))
            .cursor_pointer()
            .child(self.chip(id, e, bg))
            .on_click(on(cx, move |a, w| a.open(w, at)))
    }

    fn week_block(&self, day: usize, x: Block, left: f32, wide: f32, cx: &mut Context<MainView>) -> Stateful<Div> {
        let (p, b) = (self.p, &self.p.book);
        let (at, i) = ((day, x.item), &b.days[day].items[x.item]);
        let e = &b.entries[i.entry];
        let (selected, over) = (self.chosen(at), i.end_ms <= p.now);
        let asked = e.answer(p.shown) == Some(Response::NeedsAction);
        let d = &b.days[day];
        let (y, high) = book::in_week(d, i, &b.zone, WEEK_HOUR);
        let (y, high) = (y + GRID_TOP, high - 2.);
        let each = (wide - 3. * (x.columns - 1) as f32) / x.columns as f32;
        let alone = x.columns == 1;
        // Short, and not from a full hour: a line of the grid does not say when.
        let start = book::short_clock(i.start_ms, &b.zone);
        let title = match alone && high < 35. && !start.ends_with(":00") && !e.band {
            true => format!("{} · {start}", e.title).into(),
            false => e.title.clone(),
        };
        let fg = self.c(if over { "text.tertiary" } else { "text.primary" });
        let note = block_note(p, e);
        let maybe = (e.answer(p.shown) == Some(Response::Tentative)).then(|| answers::label(Response::Tentative).to_string());
        // The outline says that it needs an answer; what waits is said.
        let said = note.clone().filter(|_| !asked || note.as_deref().is_some_and(|n| n.ends_with("waits"))).or(maybe);
        let sub = (alone && high >= 35.).then(|| [Some(i.time.to_string()), said].into_iter().flatten().collect::<Vec<_>>().join(" · "));
        let id = format!("cal-week-block-{day}-{}", x.item);
        let (sel, name) = (id.clone(), format!("{id}-title"));
        let label = [Some(d.date.strftime("%A").to_string()), Some(i.time.to_string()), Some(e.title.to_string()), note].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let block = div()
            .id(("cal-week-block", day * 10_000 + x.item))
            .debug_selector(move || sel.clone())
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(selected)
            .absolute()
            .left(px(left + (each + 3.) * x.column as f32))
            .w(px(each))
            .top(px(y + 1.))
            .h(px(high))
            .overflow_hidden()
            .rounded(px(5.))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(px(1.));
        let bg = if selected { self.t.row_selected(true) } else { self.c(if asked { "bg.window" } else { "bg.row.hover" }) };
        let right = if alone { 8. } else { 6. };
        let block = match asked {
            true => block.pl(px(7.)).pr(px(right)).pt(px(2.)).border_1().border_color(self.c("warning.text")).bg(bg),
            false => block.pl(px(5.)).pr(px(right)).pt(px(3.)).border_l(px(3.)).border_color(self.colour(e)).bg(bg),
        };
        // Beside others there is little room: the title takes the lines there are.
        let title = match alone {
            true => cut(text(title, 12., 600., fg)).flex_none(),
            false => tx(title, 11., 13., 600., fg, false).w_full().max_h(px(((high - 4.) / 13.).floor().max(1.) * 13.)).overflow_hidden(),
        };
        block.child(title.probe(name)).children(sub.map(|s| cut(text(s, 11., 400., self.c("text.secondary"))).flex_none().probe(format!("{id}-sub")))).on_click(on(cx, move |a, w| a.open(w, at)))
    }
}
