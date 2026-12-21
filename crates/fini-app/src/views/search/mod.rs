//! Drawing for the search area (see `crate::search`). Owned by the search area worker.
//!
//! The box under the search field while it has something to offer (the parse
//! error underlined, completions, recent searches; D177), and the tabs and
//! chips above a search's results.

use crate::search::{ResultTab, SearchArea};
use crate::theme::{Theme, RADIUS_CHIP, RADIUS_POPOVER, SPACING};
use crate::views::main::model::WindowModel;
use crate::views::main::MainView;
use accesskit::Role;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, SharedString};

fn label(t: &Theme, text: impl Into<SharedString>, token: &str, size: &str) -> gpui::Div {
    let f = t.font(size);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(t.hsla(token)).child(text.into())
}

fn mono(t: &Theme, text: impl Into<SharedString>, color: gpui::Hsla) -> gpui::Div {
    div().font_family(t.font("font.mono").family).text_size(px(11.)).line_height(px(14.)).text_color(color).child(text.into())
}

/// The header over a search's results (window-search-results): tabs for
/// all accounts, the account with the most results and the results with
/// attachments; then the query's operators as chips and "+ operator". The
/// per-account status chips (REQ-SRC-05/06) join the chip row while any
/// account is loading or failed; once all have answered, the footer names them.
pub fn list_header(a: &SearchArea, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let q = a.query_of(&w.view)?;
    let t = w.shared.borrow().theme();
    let link = t.accent_hsla(crate::theme::AccentRole::Link);
    let rows = a.results.get(&q).map(|l| l.rows.clone()).unwrap_or_default();
    let (top, attach) = {
        let s = w.shared.borrow();
        let mb = &s.mailbox;
        let name = |id: &fini_core::ids::AccountId| mb.account(id).map(|a| a.name()).unwrap_or_else(|| id.to_string());
        let mut per: std::collections::BTreeMap<fini_core::ids::AccountId, usize> = Default::default();
        for h in &rows {
            *per.entry(h.account.clone()).or_default() += 1;
        }
        // The account on show keeps its tab while others' results arrive.
        let top = match &a.tab {
            ResultTab::Account(id) => Some((id.clone(), per.get(id).copied().unwrap_or(0))),
            _ => per.into_iter().max_by(|x, y| x.1.cmp(&y.1).then_with(|| name(&y.0).cmp(&name(&x.0)))),
        };
        let top = top.map(|(id, n)| (ResultTab::Account(id.clone()), name(&id), n));
        (top, a.under(w, &q, &ResultTab::Attachments).len())
    };
    let mut tabs = vec![(ResultTab::All, "All accounts".to_string(), rows.len())];
    if let Some(top) = top.filter(|_| a.merges.get(&q).is_some_and(|m| m.accounts.len() > 1)) {
        tabs.push(top);
    }
    tabs.push((ResultTab::Attachments, "Attachments".to_string(), attach));
    let mut row = div().flex().items_end().gap(px(20.)).px(px(20.)).pt(px(16.));
    for (k, (tab, name, count)) in tabs.into_iter().enumerate() {
        let on = tab == a.tab;
        let (lc, cc) = if on { (t.hsla("text.primary"), link) } else { (t.hsla("text.secondary"), t.hsla("text.tertiary")) };
        let w8 = gpui::FontWeight(if on { 600.0 } else { 400.0 });
        row = row.child(
            div()
                .id(("search-tab", k))
                .debug_selector(move || format!("search-tab-{k}"))
                .role(Role::Tab)
                .aria_label(format!("{name}, {count}"))
                .aria_selected(on)
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().text_size(px(13.)).font_weight(w8).text_color(lc).child(name))
                        .child(div().text_size(px(12.)).font_weight(w8).text_color(cc).child(count.to_string())),
                )
                .child(div().h(px(2.)).when(on, |d| d.bg(link)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| this.run("fini.search.tab", Some(&tab.arg()), window, cx))),
        );
    }
    let tabs = div()
        .h(px(46.))
        .flex_none()
        .flex()
        .justify_between()
        .items_end()
        .pr(px(20.))
        .border_b_1()
        .border_color(t.hsla("border.subtle"))
        .child(row)
        .child(
            div()
                .id("list-search-hint")
                .debug_selector(|| "list-search-hint".into())
                .role(Role::Button)
                .aria_label("Search mail")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| this.run("fini.search", None, window, cx)))
                .flex()
                .items_center()
                .gap(px(6.))
                .pb(px(12.))
                .child(crate::icons::icon("search", 14.0, t.hsla("text.tertiary")))
                .child(mono(&t, "/", t.hsla("text.tertiary"))),
        );
    let mut bar = div()
        .id("search-chips")
        .debug_selector(|| "search-chips".into())
        .role(Role::Group)
        .aria_label("Search scope")
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .px(px(20.))
        .py(px(8.))
        .border_b_1()
        .border_color(t.hsla("border.subtle"));
    for (i, op) in crate::search::operator_chips(&q).into_iter().enumerate() {
        bar = bar.child(
            div()
                .debug_selector(move || format!("search-operator-{i}"))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(RADIUS_CHIP))
                .bg(t.hsla("bg.row.hover"))
                .border_1()
                .border_color(t.hsla("border.subtle"))
                .child(mono(&t, op, t.hsla("text.primary"))),
        );
    }
    bar = bar.child(
        div()
            .id("search-add-operator")
            .debug_selector(|| "search-add-operator".into())
            .role(Role::Button)
            .aria_label("Add operator")
            .px(px(8.))
            .py(px(3.))
            .rounded(px(RADIUS_CHIP))
            .border_1()
            .border_color(t.hsla("border.subtle"))
            .cursor_pointer()
            .child(mono(&t, "+ operator", t.hsla("text.secondary")))
            .on_click(cx.listener(|this, _, window, cx| this.run("fini.search", Some("operator"), window, cx))),
    );
    let chips = a.chips(&q);
    let settled = chips.iter().all(|c| !c.error && !c.pending);
    for (i, c) in chips.into_iter().enumerate().filter(|_| !settled) {
        let token = if c.error { "critical.text" } else if c.pending { "text.tertiary" } else { "text.secondary" };
        let mut chip = div()
            .id(("search-chip", i))
            .debug_selector(move || format!("search-chip-{i}"))
            .role(if c.error { Role::Button } else { Role::Status })
            .aria_label(c.text.clone())
            .px(px(SPACING[2]))
            .rounded(px(RADIUS_CHIP))
            .bg(t.hsla(if c.error { "bg.critical.tint" } else { "bg.badge" }))
            .child(label(&t, c.text.clone(), token, "font.footer"));
        if let Some(acct) = c.retry {
            chip = chip.on_click(cx.listener(move |this, _, window, cx| this.run("fini.search.retry", Some(acct.as_str()), window, cx)));
        }
        bar = bar.child(chip);
    }
    Some(div().flex_none().flex().flex_col().child(tabs).child(bar).into_any_element())
}

/// The field's distance from the window's right edge (the toolbar's padding,
/// Compose, Agents and their gaps), and its width.
const FIELD_RIGHT: f32 = 80.0;
pub const FIELD_WIDTH: f32 = 320.0;
/// The tab row over a list.
const TABS_HEIGHT: f32 = 46.0;
const ROW: f32 = 34.0;
const ROWS_SHOWN: f32 = 8.0;

/// The field stands over the list column (a narrow window, or no reader
/// beside the list), whose tab row the box must clear (D177).
fn over_list(w: &WindowModel) -> bool {
    use crate::state::layout::{Column, Mode, ReaderPosition};
    let field = w.width - FIELD_RIGHT - FIELD_WIDTH;
    w.mode() == Mode::Stacked || w.layout.reader != ReaderPosition::Right || field < w.layout.sidebar_drawn(w.width) + w.layout.width(Column::List)
}

/// The box under the field, hanging from the toolbar: the usual place.
pub fn under_field(w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let a = crate::areas::area_ref::<SearchArea>(w).filter(|_| !over_list(w))?;
    // The field is 28 pt, centred in the toolbar: 40 pt down is 4 pt below it.
    popover(a, w, cx).map(|p| gpui::deferred(p.top(px(40.)).left_0()).with_priority(1).into_any_element())
}

/// The box under the field and below the list's tab row, when the field
/// stands over the list.
pub fn under_tabs(w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let a = crate::areas::area_ref::<SearchArea>(w).filter(|_| over_list(w))?;
    popover(a, w, cx).map(|p| gpui::deferred(p.top(px(TABS_HEIGHT + 4.)).right(px(FIELD_RIGHT))).with_priority(1).into_any_element())
}

/// The query with the error position underlined (REQ-SRC-07), and why.
fn error_line(t: &Theme, text: &str, e: &crate::search::query::ParseError) -> gpui::Div {
    let at = e.position.min(text.len());
    let end = text[at..].chars().next().map(|c| at + c.len_utf8()).unwrap_or(at);
    let mid = if end > at { text[at..end].to_string() } else { " ".to_string() };
    div()
        .px(px(10.))
        .py(px(6.))
        .child(
            div()
                .id("search-error")
                .debug_selector(|| "search-error".into())
                .role(Role::Alert)
                .aria_label(format!("Query error: {}", e.message))
                .flex()
                .child(label(t, text[..at].to_string(), "text.primary", "font.ui"))
                .child(
                    div()
                        .id("search-error-underline")
                        .debug_selector(|| "search-error-underline".into())
                        .border_b_2()
                        .border_color(t.hsla("critical.text"))
                        .child(label(t, mid, "critical.text", "font.ui")),
                )
                .child(label(t, text[end..].to_string(), "text.primary", "font.ui")),
        )
        .child(label(t, e.message.clone(), "critical.text", "font.footer"))
}

/// Recent searches or completions, drawn as the command palette's sheet and
/// rows (command-palette frame). `None` when there is nothing to offer.
fn popover(a: &SearchArea, w: &WindowModel, cx: &mut Context<MainView>) -> Option<gpui::Stateful<gpui::Div>> {
    if !a.box_open(w) {
        return None;
    }
    let t = &w.shared.borrow().theme();
    let ui = |s: String, size: f32, token: &str| div().font_family(t.font("font.ui").family).text_size(px(size)).line_height(px((size * 1.21).round())).text_color(t.hsla(token)).whitespace_nowrap().child(s);
    let mut panel = div()
        .id("search-dropdown")
        .debug_selector(|| "search-dropdown".into())
        .role(Role::ListBox)
        .aria_label("Search suggestions")
        .absolute()
        .w(px(FIELD_WIDTH))
        .rounded(px(RADIUS_POPOVER))
        .bg(t.hsla("bg.raised"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .shadow_lg()
        .occlude()
        // A click on the box is not one on the field behind it.
        .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .on_mouse_down_out(cx.listener(|this, _, window, cx| this.run("fini.search.dismiss", None, window, cx)));
    if let Some(e) = a.error.as_ref().filter(|_| !w.search.text.is_empty()) {
        panel = panel.child(error_line(t, &w.search.text, e));
    }
    let items = a.items(w);
    if items.is_empty() {
        return Some(panel);
    }
    // The frame's highlight in dark is the value of `border.subtle`;
    // `bg.row.hover` is all but the sheet's own colour there, and would not show.
    let lit = t.hsla(if t.appearance == crate::theme::Appearance::Dark { "border.subtle" } else { "bg.row.hover" });
    let mut rows = div().id("search-dropdown-rows").p(px(6.)).max_h(px(ROW * ROWS_SHOWN + 12.)).overflow_y_scroll().track_scroll(&a.scroll).flex().flex_col();
    for (i, it) in items.into_iter().enumerate() {
        let on = a.pick == Some(i);
        let prefix = if it.recent { "search-recent" } else { "search-suggestion" };
        rows = rows.child(
            div()
                .id((prefix, i))
                .debug_selector(move || format!("{prefix}-{i}"))
                .role(Role::ListBoxOption)
                .aria_label(format!("{}, {}", it.label, it.kind))
                .aria_selected(on)
                .h(px(ROW))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|d| d.bg(lit))
                .when(on, |d| d.bg(lit))
                .child(crate::icons::icon(it.icon, 14., t.hsla("text.secondary")))
                .child(ui(it.label, 13., "text.primary").flex_1().min_w_0().overflow_hidden().text_ellipsis())
                .child(ui(it.kind, 11., "text.tertiary").flex_none())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.run("fini.search.accept", Some(&i.to_string()), window, cx);
                })),
        );
    }
    Some(panel.child(rows))
}
