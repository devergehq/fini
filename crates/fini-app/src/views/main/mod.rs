//! The main viewer, thread and compose windows (10). Drawing only: state
//! and behaviour live in [`model::WindowModel`].

pub mod a11y;
pub mod copy;
pub mod model;
mod toast;

use crate::app::{self, AppItem, EditItem, RunCommand, WindowItem};
use crate::views::probe::Probe;
use crate::state::mailbox::View;
use crate::state::layout::{Column, Mode, ReaderPosition, WindowKind, DIVIDER_HIT, READER_BODY_MAX};
use crate::theme::{AccentRole, Theme, RADIUS_CARD, RADIUS_CHIP, RADIUS_INPUT, RADIUS_POPOVER, SPACING, TOOLBAR_HEIGHT};
use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    div, px, uniform_list, AnyElement, AnyWindowHandle, Context, FocusHandle, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    SharedString, Subscription, UniformListScrollHandle, Window, WindowAppearance,
};
use crate::keymap::keystroke::Stroke;
use crate::compose::copies;
use crate::views::question;
use model::{account_and_address, Dialog, Overlay, Pane, Placement, WindowModel, AUTH_MARK};

pub type Waiting = (Vec<(String, crate::compose::store::SendState)>, Option<(crate::compose::engine::QuitState, crate::compose::engine::QuitCase)>);

pub struct MainView {
    pub model: WindowModel,
    pub origin: Option<AnyWindowHandle>,
    focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    drag: Option<(Column, f32, f32)>,
    /// ⌘-hold shortcut hints (D161): ⌘ is down on its own, the hints are
    /// showing, and the generation that cancels a pending reveal.
    cmd_held: bool,
    pub cmd_hints: bool,
    cmd_gen: u64,
    /// The caret's blink task is running (only while a composer has focus).
    blinking: bool,
    /// The toast whose time is running, by its id.
    toast_timed: u64,
    /// Every send and its state, and the quit in progress, as of this
    /// window's last compose tick ([`crate::views::compose::tick_app`]).
    pub waiting: Option<Waiting>,
    /// The platform is closing this window (its close button): a close it
    /// asks for is already happening, so the view does not remove it again.
    pub platform_closing: bool,
    /// What the menus were last built from in the reader.
    menu_facts: Option<(fini_core::ids::ThreadId, usize, usize, bool, bool)>,
    /// What is closing this viewer, for the log.
    pub close_reason: Option<&'static str>,
    /// Minimised to the Dock, as last logged.
    minimised: bool,
    /// The question the last frame drew, and since when.
    question: Option<(String, std::time::Instant)>,
    /// Enter is down: a key held since before a question came must not answer it.
    enter_down: bool,
    /// That question is the quit question before it with other buttons: a press
    /// that was meant for the old ones does not count.
    question_turned: bool,
    /// Where key presses go while the reply typed here gets its own window.
    pub reply_keys: Option<app::ReplyKeys>,
    /// Frames drawn, for tests.
    pub frames: usize,
    _subs: Vec<Subscription>,
}

/// Half a caret blink, as macOS text fields.
pub const CARET_BLINK: std::time::Duration = std::time::Duration::from_millis(530);

/// How long ⌘ must be held alone before the sidebar shows its shortcut
/// hints (D161): long enough that a ⌘-shortcut never flashes them.
pub const HINT_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

fn appearance_of(a: WindowAppearance) -> crate::theme::Appearance {
    match a {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => crate::theme::Appearance::Dark,
        _ => crate::theme::Appearance::Light,
    }
}

impl MainView {
    pub fn new(model: WindowModel, origin: Option<AnyWindowHandle>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        model.shared.borrow_mut().system_appearance = appearance_of(window.appearance());
        // Follow the system appearance within a frame (REQ-APP-02).
        let appearance = cx.observe_window_appearance(window, |this, window, cx| this.system_appearance_changed(window.appearance(), cx));
        let bounds = cx.observe_window_bounds(window, |this, window, cx| {
            let s = window.viewport_size();
            this.model.width = f32::from(s.width);
            this.model.height = f32::from(s.height);
            cx.notify();
        });
        // The window's close button closes a compose window the way ⌘W does:
        // the draft is saved and focus goes back to the window it came from.
        if model.kind == crate::state::layout::WindowKind::Compose {
            let me = cx.entity().downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                // A draft with a question open stays until it is answered.
                me.update(cx, |v, cx| {
                    v.platform_closing = true;
                    v.run("window.close", None, window, cx);
                    v.platform_closing = !crate::compose::asks(&v.model);
                    v.platform_closing
                })
                .unwrap_or(true)
            });
        }
        // A viewer's close button: keep it for a Dock click to reopen as
        // it was (D173).
        if model.kind == crate::state::layout::WindowKind::Viewer {
            let me = cx.entity().downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = me.update(cx, |v, cx| {
                    v.close_reason = Some("close button");
                    app::remember_viewer(cx, &v.model, window)
                });
                true
            });
            let id = app::log_id(window);
            cx.on_release(move |v, _| tracing::info!(window = id, reason = v.close_reason.unwrap_or("quit, or closed by macOS"), "main window: closed")).detach();
        }
        let s = window.viewport_size();
        let mut model = model;
        model.width = f32::from(s.width);
        model.height = f32::from(s.height);
        // Hints hide when the window loses focus (⌘-Tab must not leave them on).
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.enter_down = false;
                this.hide_hints(cx);
                return;
            }
            // The person is back here.
            if matches!(this.reply_keys, Some(app::ReplyKeys::To(_))) {
                this.reply_keys = None;
            }
            app::default_mail_again(cx);
            // The menu bar is this window's now: which windows are open may have
            // changed while another had it.
            let v = cx.entity();
            cx.defer(move |cx| v.update(cx, |v, cx| app::refresh_menus(cx, &v.model)));
        });
        MainView {
            model,
            origin,
            focus,
            list_scroll: UniformListScrollHandle::new(),
            drag: None,
            cmd_held: false,
            cmd_hints: false,
            cmd_gen: 0,
            blinking: false,
            toast_timed: 0,
            waiting: None,
            platform_closing: false,
            menu_facts: None,
            close_reason: None,
            minimised: false,
            question: None,
            enter_down: false,
            question_turned: false,
            reply_keys: None,
            frames: 0,
            _subs: vec![appearance, bounds, activation],
        }
    }

    /// Log this viewer going to the Dock or coming back, once each way.
    pub fn note_minimised(&mut self, now: bool, id: u64) {
        if now == self.minimised {
            return;
        }
        self.minimised = now;
        if now {
            tracing::info!(window = id, reason = "minimised", "main window: hidden");
        } else {
            tracing::info!(window = id, reason = "no longer minimised", "main window: restored");
        }
    }

    /// ⌘ went down alone: show the hints after [`HINT_DELAY`] unless ⌘ is
    /// released, another modifier or key joins it, or the window blurs.
    fn modifiers_changed(&mut self, m: gpui::Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let cmd_only = m.platform && !m.control && !m.alt && !m.shift && !m.function;
        if !cmd_only || !window.is_window_active() {
            self.hide_hints(cx);
            return;
        }
        if self.cmd_held {
            return;
        }
        self.cmd_held = true;
        self.cmd_gen += 1;
        let gen = self.cmd_gen;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HINT_DELAY).await;
            this.update(cx, |this, cx| {
                if this.cmd_held && this.cmd_gen == gen {
                    this.cmd_hints = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn hide_hints(&mut self, cx: &mut Context<Self>) {
        self.cmd_held = false;
        self.cmd_gen += 1;
        if self.cmd_hints {
            self.cmd_hints = false;
            cx.notify();
        }
    }

    /// The system appearance changed: recolour on the next frame (REQ-APP-02).
    pub fn system_appearance_changed(&mut self, a: WindowAppearance, cx: &mut Context<Self>) {
        self.model.shared.borrow_mut().system_appearance = appearance_of(a);
        cx.notify();
    }

    /// The theme this window draws with.
    pub fn current_theme(&self) -> Theme {
        self.theme()
    }

    /// Blink the caret while a composer in this window has focus; the task
    /// ends when it loses focus, so no window wakes for nothing.
    fn ensure_blink(&mut self, cx: &mut Context<Self>) {
        if self.blinking || self.model.focus != Pane::Compose || self.model.compose.is_none() {
            return;
        }
        self.blinking = true;
        cx.spawn(async move |this, cx| {
            let mut seen = u64::MAX;
            loop {
                cx.background_executor().timer(CARET_BLINK).await;
                let go = this
                    .update(cx, |v, cx| {
                        if v.model.focus != Pane::Compose || v.model.compose.is_none() {
                            v.blinking = false;
                            v.model.caret_on = true;
                            return false;
                        }
                        if v.model.caret_epoch == seen {
                            v.model.caret_on = !v.model.caret_on;
                            cx.notify();
                        } else {
                            // Typed or clicked since the last beat: stay on one more.
                            seen = v.model.caret_epoch;
                        }
                        true
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
    }

    /// Called after every state change: run requests, retitle, refresh menus.
    pub fn after_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.settle_reply();
        crate::search::follow(&mut self.model);
        crate::views::attachments::sheet::follow(&mut self.model, window, cx);
        crate::compose::typed(&mut self.model);
        self.model.caret_on = true;
        self.model.caret_epoch += 1;
        self.ensure_blink(cx);
        app::handle_requests(self, window, cx);
        if crate::compose::take_file_picker_request(&self.model) {
            crate::views::compose::pick_files(window, cx);
        }
        window.set_window_title(&self.model.title());
        // The list draws no band rows (they are the band card's lines), so its
        // items start after them.
        let band = self.model.list().iter().take_while(|r| r.critical_band).count();
        if self.model.cursor >= band {
            self.list_scroll.scroll_to_item(self.model.cursor - band, gpui::ScrollStrategy::Top);
        }
        if self.model.chord.is_pending() {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(crate::keymap::chord::CHORD_HINT_AFTER).await;
                let _ = this.update(cx, |_, cx| cx.notify());
                cx.background_executor().timer(crate::keymap::chord::CHORD_TIMEOUT).await;
                let _ = this.update(cx, |v, cx| {
                    v.model.chord.expire(std::time::Instant::now());
                    cx.notify();
                });
            })
            .detach();
        }
        let m = &self.model;
        app::refresh_menus(cx, m);
        cx.notify();
    }

    /// Remember which question this frame drew.
    fn note_question(&mut self, cx: &mut Context<Self>) {
        let name = question::asked(&self.model).map(|q| q.name);
        if name != self.question.as_ref().map(|q| q.0.clone()) {
            self.model.ring.clear();
            let before = self.question.as_ref().map(|q| question::sheet(&q.0).to_string());
            self.question_turned = before.as_deref() == Some("quit-sheet") && name.as_deref().map(question::sheet) == Some("quit-sheet");
            self.question = name.map(|n| (n, cx.background_executor().now()));
        }
    }

    /// Whether the question asked now is the one on screen. An answer is for
    /// what the person saw, never for one that has just taken its place.
    pub fn question_drawn(&self, cx: &gpui::App) -> bool {
        let name = question::asked(&self.model).map(|q| q.name);
        name == self.question.as_ref().map(|q| q.0.clone()) && !(self.question_turned && self.question_new(cx))
    }

    fn question_new(&self, cx: &gpui::App) -> bool {
        self.question.as_ref().is_some_and(|q| cx.background_executor().now().duration_since(q.1) < question::SETTLE)
    }

    /// Give a key to the question on screen. `None` when there is none, or the
    /// key acts on the app itself.
    pub fn question_key(&mut self, stroke: &Stroke, window: &mut Window, cx: &mut Context<Self>) -> Option<()> {
        let enter = stroke.key == "enter";
        let held = enter && self.enter_down;
        self.enter_down |= enter;
        let q = question::asked(&self.model)?;
        if self.model.question_passes(stroke) {
            return None;
        }
        // The rest of a chord begun before the question came is void.
        self.model.chord.cancel();
        let drawn = self.question.as_ref().is_some_and(|d| d.0 == q.name);
        let new = !drawn || (q.by_itself || self.question_turned) && self.question_new(cx);
        if held || new {
            cx.notify();
            return Some(());
        }
        match self.model.ring.key(&q, stroke) {
            question::Press::Button(id) => question::press(self, id, window, cx),
            question::Press::Type => {
                self.model.question_types(stroke);
                self.after_change(window, cx);
            }
            question::Press::Moved => cx.notify(),
            question::Press::Nothing => {}
        }
        Some(())
    }

    pub fn run(&mut self, cmd: &str, arg: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        // Edit › Select All and Copy are ⌘A and ⌘C: the message's text while
        // it has the keys or a selection (REQ-RDR-37).
        let text = matches!(cmd, "fini.select_all" | "fini.copy_thread") && app::reader_text(self, cmd == "fini.select_all", cx);
        if cmd == "text.paste" {
            app::paste_here(self, cx);
        } else if !text {
            self.model.run_arg(cmd, arg);
        }
        self.after_change(window, cx);
    }

    pub(crate) fn theme(&self) -> Theme {
        self.model.shared.borrow().theme()
    }
}

/// The display name of a search result's sender ("Name <a@b>" → "Name").
fn hit_sender(from: &str) -> String {
    match from.split_once(" <") {
        Some((name, _)) if !name.is_empty() => name.to_string(),
        _ => from.trim_matches(['<', '>']).to_string(),
    }
}

/// A sidebar entry's selector name: "All accounts" → `all-accounts`.
fn slug(s: &str) -> String {
    s.trim().to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-")
}

fn h(t: &Theme, name: &str) -> Hsla {
    t.hsla(name)
}

/// A label with byte ranges drawn on the highlight tint (search matches).
pub fn label_hl(t: &Theme, text: String, ranges: Vec<std::ops::Range<usize>>, token: &str, size: &str) -> gpui::Div {
    if ranges.is_empty() {
        return label(t, text, token, size);
    }
    let style = gpui::HighlightStyle { background_color: Some(h(t, "bg.warning.tint")), font_weight: Some(gpui::FontWeight::SEMIBOLD), ..Default::default() };
    let f = t.font(size);
    div()
        .font_family(f.family)
        .font_weight(gpui::FontWeight(f.weight as f32))
        .text_size(px(f.size))
        .line_height(px(f.line))
        .text_color(h(t, token))
        .child(gpui::StyledText::new(text).with_highlights(ranges.into_iter().map(|r| (r, style))))
}

/// A field's text with its selection, as the other fields draw it.
fn selected_text(t: &Theme, b: &crate::state::text::TextBuffer, piece: impl Fn(String) -> gpui::Div) -> gpui::Div {
    crate::views::textline::buffer(b, None, 14., "query-caret", t.accent_hsla(AccentRole::Selection).opacity(0.35), piece)
}

/// What is typed in the query of the palette or the Label list.
fn query_text(t: &Theme, b: &crate::state::text::TextBuffer) -> gpui::Div {
    let piece = |s: String| txt(t, s, 15.0, 400.0, h(t, "text.primary"));
    match b.selection() {
        None => piece(b.text.clone()),
        Some(_) => selected_text(t, b, piece),
    }
}

/// Text at the design's sizes: line height is the size × 1.21, rounded, as Inter sets it.
fn txt(t: &Theme, text: impl Into<SharedString>, size: f32, weight: f32, color: Hsla) -> gpui::Div {
    div()
        .font_family(t.font("font.ui").family)
        .text_size(px(size))
        .line_height(px((size * 1.21).round()))
        .font_weight(gpui::FontWeight(weight))
        .text_color(color)
        .child(text.into())
}

fn label(t: &Theme, text: impl Into<SharedString>, token: &str, size: &str) -> gpui::Div {
    let f = t.font(size);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(h(t, token)).child(text.into())
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frames += 1;
        let t = self.theme();
        window.set_window_title(&self.model.title());
        self.model.refresh_derived();
        // A reply whose conversation is gone goes to its window in this same
        // step: no key press comes between (D205).
        if self.model.requests.iter().any(|r| matches!(r, model::Request::ReplyAlone { .. })) {
            app::handle_requests(self, window, cx);
        }
        let bar_changed = self.model.follow_shortcut_bar();
        self.ensure_blink(cx);
        self.ensure_toast_ends(cx);
        if let Some(r) = crate::areas::area_ref::<crate::reader::ReaderArea>(&self.model) {
            r.asking.set(false);
        }
        let kind = self.model.kind;
        let mut root = div()
            .id("fini-root")
            .role(Role::Window)
            .aria_label(self.model.title())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(h(&t, "bg.window"))
            .font_family(t.font("font.ui").family)
            .text_color(h(&t, "text.primary"))
            .on_action(cx.listener(|this, a: &RunCommand, window, cx| this.run(&a.id, a.arg.as_deref(), window, cx)))
            .on_action(cx.listener(|this, a: &AppItem, window, cx| this.run(&a.id, None, window, cx)))
            .on_action(cx.listener(|this, a: &EditItem, window, cx| {
                let id = this.model.edit_item(&a.id);
                this.run(id, None, window, cx)
            }))
            .on_action(cx.listener(|this, a: &WindowItem, window, cx| this.run(&a.id, None, window, cx)))
            .on_modifiers_changed(cx.listener(|this, e: &gpui::ModifiersChangedEvent, window, cx| this.modifiers_changed(e.modifiers, window, cx)))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.reply_keys = None))
            .capture_key_up(cx.listener(|this, e: &gpui::KeyUpEvent, _, _| {
                if e.keystroke.key == "enter" {
                    this.enter_down = false;
                }
            }))
            // Any key pressed while ⌘ is down is a ⌘-shortcut: it cancels the
            // reveal (capture phase, so it runs before any handler stops it).
            .capture_key_down(cx.listener(|this, _: &gpui::KeyDownEvent, _, _| {
                this.cmd_held = false;
                this.cmd_gen += 1;
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some((col, start_x, start_w)) = this.drag {
                    if e.pressed_button == Some(MouseButton::Left) {
                        this.model.layout.set_width(col, start_w + f32::from(e.position.x) - start_x);
                        cx.notify();
                    } else {
                        this.drag = None;
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None));
        root = root.child(self.toolbar(&t, cx));
        // The update banner offers "Install and Relaunch" when clicked (REQ-PLT-14).
        let update_banner = {
            let sh = self.model.shared.borrow();
            sh.update.staged.as_ref().and(sh.update.banner())
        };
        for (i, b) in self.model.banners().into_iter().enumerate() {
            let is_update = update_banner.as_ref() == Some(&b.text);
            // A draft that can't be opened: the way to it (REQ-CMP-47).
            let link = self.model.shared.borrow().not_opened.clone().filter(|_| b.text == crate::compose::elsewhere::not_shown());
            let (line, line2) = (b.text.clone(), b.text.clone());
            let open = link.map(|url| {
                crate::views::reader::button(&t, ("banner-open-in-gmail", i), "banner-open-in-gmail".into(), "Open in Gmail".into()).flex_none().on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url);
                    this.model.click_banner(&line2);
                    this.after_change(window, cx);
                }))
            });
            // A file that could not be read: the way to it (REQ-SET-04).
            let file = crate::settings::unread::notice(&self.model.shared.borrow()).filter(|(line, _)| *line == b.text).map(|(_, file)| file);
            // The same for drafts and messages (REQ-CMP-56), which the person can delete.
            let aside = copies::of_line(&self.model.shared.borrow(), &b.text);
            let delete = aside.clone().filter(|a| a.may_delete()).map(|a| {
                let line = b.text.clone();
                crate::views::reader::button(&t, ("banner-delete-file", i), "banner-delete-file".into(), "Delete".into()).flex_none().on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.model.dialog = Some(Dialog::DeleteFile { file: a.file.clone(), line: line.clone() });
                    this.after_change(window, cx);
                }))
            });
            let file = file.or(aside.map(|a| a.file));
            let show = file.map(|file| {
                crate::views::reader::button(&t, ("banner-show-in-finder", i), "banner-show-in-finder".into(), "Show in Finder".into()).flex_none().on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    crate::settings::unread::show(&file);
                }))
            });
            let tok = if b.critical { "banner.critical" } else { "banner.warning" };
            let (_, bg) = crate::theme::tokens::COMPOSITES.iter().find(|c| c.0 == tok).map(|c| (c.1, c.2)).unwrap_or((&[], "bg.raised"));
            let focused = self.model.focus == Pane::Banner;
            root = root.child(
                div()
                    .id(("banner", i))
                    .debug_selector(|| format!("banner-{i}"))
                    .role(Role::Alert)
                    .aria_label(b.text.clone())
                    .px(px(SPACING[4]))
                    .py(px(SPACING[2]))
                    .bg(h(&t, bg))
                    .when(focused, |d| d.border_2().border_color(t.accent_hsla(AccentRole::FocusRing)))
                    .flex()
                    .items_center()
                    .gap(px(SPACING[2]))
                    .child(label(&t, b.text, if b.critical { "critical.text" } else { "warning.text" }, "font.ui").flex_1().min_w_0())
                    .children(open)
                    .children(show)
                    .children(delete)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if is_update {
                            if let Some(h) = window.window_handle().downcast::<MainView>() {
                                cx.defer(move |cx| crate::update::offer_install(cx, h));
                            }
                            return;
                        }
                        this.model.click_banner(&line);
                        this.after_change(window, cx);
                    })),
            );
        }
        let body = match kind {
            WindowKind::Compose => self.compose_area(&t, cx).into_any_element(),
            WindowKind::Thread => self.reader(&t, cx).into_any_element(),
            _ => self.columns(&t, cx).into_any_element(),
        };
        root = root.child(div().relative().flex_1().min_h_0().flex().child(body).children(crate::views::search::under_tabs(&self.model, cx)));
        root = root.children(self.toast_strip(&t, cx));
        // A compose window has its own action bar in place of the footer (D144).
        if self.model.layout.footer_visible && kind != WindowKind::Compose {
            root = root.child(self.footer(&t));
        }
        // Under every question, menu and palette: they are asked about it, or over it.
        if let Some(c) = &self.model.compose {
            if c.placement == Placement::Card {
                root = root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(t.hsla("bg.overlay.scrim"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().id("compose-card").debug_selector(|| "compose-card".into()).w(px(720.)).h(px(560.)).rounded(px(RADIUS_CARD)).bg(h(&t, "bg.raised")).child(self.compose_area(&t, cx))),
                );
            }
        }
        if let Some(o) = self.overlay(&t, cx) {
            root = root.child(o);
        }
        if let Some(o) = self.area_slot(crate::areas::Slot::Overlay, cx) {
            root = root.child(o);
        }
        if let Some(d) = self.dialog(&t, cx) {
            root = root.child(d);
        }
        self.note_question(cx);
        if let Some(menu) = self.row_menu(&t, window, cx) {
            root = root.child(menu);
        }
        // Drawing opens a conversation in the reader, and a click there changes
        // it without a command: the menus follow once it has. So does the
        // shortcut bar's mark when Settings switched it.
        let facts = crate::reader::menu_facts(&self.model);
        if (bar_changed || facts != self.menu_facts) && window.is_window_active() {
            self.menu_facts = facts;
            let v = cx.entity();
            cx.defer(move |cx| v.update(cx, |v, cx| app::refresh_menus(cx, &v.model)));
        }
        root
    }
}

impl MainView {
    /// The 44 pt band, as the inbox design frame draws it (REQ-WIN-01, REQ-WIN-02,
    /// D129): traffic lights over the sidebar; the view title and its scope over
    /// the list; then search, Compose and Agents at the right end.
    fn toolbar(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let m = &self.model;
        let mode = m.mode();
        let sidebar_w = m.layout.sidebar_drawn(m.width);
        let traffic = if m.full_screen { 0.0 } else { 80.0 };
        let ui = t.font("font.ui").family;
        let mono = t.font("font.mono").family;
        let text = |s: String, color: Hsla, weight: f32| div().font_family(ui).text_size(px(13.)).line_height(px(16.)).font_weight(gpui::FontWeight(weight)).text_color(color).child(s);
        let mut bar = div()
            .id("toolbar")
            .debug_selector(|| "toolbar".into())
            .role(Role::Toolbar)
            .aria_label("Toolbar")
            .h(px(TOOLBAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(16.))
            .pr(px(16.))
            .bg(h(t, "bg.sidebar"))
            .border_b_1()
            .border_color(h(t, "border.subtle"));
        if m.kind == WindowKind::Compose {
            // The compose window's band (compose-new-message, D144): the title
            // centred, the draft status at the right, no toolbar buttons.
            let (title, status) = crate::views::compose::window_title(m).unwrap_or_else(|| ("New message".into(), None));
            return bar
                .relative()
                .child(div().absolute().inset_0().flex().items_center().justify_center().child(text(title, h(t, "text.primary"), 600.0).probe("view-title")))
                .child(div().flex_1())
                .when_some(status, |d, s| d.child(div().font_family(mono).text_size(px(11.)).line_height(px(15.)).font_weight(gpui::FontWeight(400.)).text_color(h(t, "text.tertiary")).probe("draft-status").child(s)))
                .into_any_element();
        }
        // The title starts over the list column: the sidebar (and its divider) or
        // the traffic lights, whichever is wider.
        let lead = if m.kind == WindowKind::Viewer && mode != Mode::IconRail && sidebar_w > crate::state::layout::ICON_RAIL { sidebar_w } else { sidebar_w.max(traffic) };
        bar = bar.child(div().w(px(lead.max(traffic))).flex_none());
        let mut title = div().id("list-segment").debug_selector(|| "list-segment".into()).flex_1().min_w_0().flex().items_center().gap(px(8.));
        if let Some(crumb) = m.thread_breadcrumb() {
            // A thread open full width: "Thread  Important › Harbour Legal" (D140).
            title = title.child(text("Thread".into(), h(t, "text.primary"), 600.0).probe("view-title"));
            title = title.child(div().debug_selector(|| "thread-breadcrumb".into()).child(text(crumb, h(t, "text.tertiary"), 400.0).probe("toolbar-scope")));
        } else if m.kind == WindowKind::Viewer {
            // A search's title is "Search"; its query stays in the search box (window-search-results).
            let calendar = m.view == View::Calendar;
            let name = if self.raw_open() && !calendar {
                "Raw source".to_string()
            } else if matches!(m.view, View::Search(_)) {
                "Search".to_string()
            } else {
                m.view.title()
            };
            title = title.child(text(name, h(t, "text.primary"), 600.0).probe("view-title"));
            let tokens = m.filter_tokens();
            // The Calendar's list says how far ahead it goes.
            let agenda = crate::areas::area_ref::<crate::calendar::area::CalendarArea>(m).is_some_and(|a| a.mode() == crate::calendar::area::Mode::Agenda);
            let ahead = (calendar && agenda).then_some("next 30 days");
            let scope = [tokens.is_empty().then_some("All accounts"), ahead].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            if !scope.is_empty() {
                title = title.child(text(scope, h(t, "text.tertiary"), 400.0).probe("toolbar-scope"));
            }
            for (i, tok) in tokens.into_iter().enumerate() {
                title = title.child(
                    div()
                        .id(("filter-token", i))
                        .debug_selector(|| "filter-token".into())
                        .role(Role::Button)
                        .aria_label(format!("Account filter {}, clear", tok.name))
                        .tooltip(a11y::tooltip(t, account_and_address(&tok.name, &tok.email)))
                        .max_w(px(160.))
                        .min_w(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(SPACING[1]))
                        .px(px(SPACING[1]))
                        .rounded(px(RADIUS_CHIP))
                        .bg(h(t, "bg.badge"))
                        .child(div().flex_none().size(px(8.)).rounded_full().bg(crate::theme::to_hsla(t.account_color(tok.color))))
                        // A long name ends in "…"; the × is always there (D215).
                        .child(label(t, tok.name, "text.primary", "font.footer").min_w_0().truncate().probe("filter-token-name"))
                        .child(label(t, "×", "text.primary", "font.footer").flex_none().probe("filter-token-x"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.model.click_filter_clear();
                            this.after_change(window, cx);
                        })),
                );
            }
        }
        bar = bar.child(title);
        if m.kind == WindowKind::Viewer {
            let empty = m.search.text.is_empty();
            let on = m.focus == Pane::Search;
            // Idle, the text as the frame draws it; while typing, the caret
            // and the selection, the caret's end kept in view.
            let shown = if on && !empty {
                let color = h(t, "text.primary");
                let line = crate::views::textline::buffer(&m.search, Some(color), 14., "search-caret", t.accent_hsla(AccentRole::Selection).opacity(0.35), |s| text(s, color, 400.0).text_size(px(12.)));
                let at_end = m.search.cursor * 2 >= m.search.text.chars().count();
                div().flex_1().min_w_0().overflow_hidden().flex().when(at_end, |d| d.justify_end()).child(line.flex_grow_1().flex_shrink_0())
            } else {
                let search_text = if empty { "Search all accounts".to_string() } else { m.search.text.clone() };
                let line = text(search_text, h(t, if empty { "text.tertiary" } else { "text.primary" }), 400.0).text_size(px(12.)).whitespace_nowrap().text_ellipsis().probe("search-placeholder");
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .when(on, |d| d.child(div().debug_selector(|| "search-caret".into()).flex_none().w(px(1.)).h(px(14.)).bg(h(t, "text.primary"))))
                    .child(line.min_w_0().overflow_hidden())
            };
            bar = bar.child(div().relative().w(px(crate::views::search::FIELD_WIDTH)).flex_none().children(crate::views::search::under_field(m, cx)).child(
                div()
                    .id("search")
                    .debug_selector(|| "search".into())
                    .role(Role::SearchInput)
                    .aria_label("Search mail")
                    .w_full()
                    .h(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .bg(h(t, "bg.row.hover"))
                    .when(m.focus == Pane::Search, |d| d.border_2().border_color(t.accent_hsla(AccentRole::FocusRing)))
                    .child(crate::icons::icon("search", 14.0, h(t, "text.tertiary")))
                    .child(shown)
                    .child(div().font_family(mono).text_size(px(11.)).text_color(h(t, "text.tertiary")).child("/"))
                    .on_click(cx.listener(|this, _, window, cx| this.run("fini.search", None, window, cx))),
            ));
        }
        let icon_button = |id: &'static str, icon: &'static str, aria: &'static str, cmd: &'static str, cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .role(Role::Button)
                .aria_label(aria)
                .size(px(16.))
                .rounded(px(4.))
                .hover(|d| d.bg(h(t, "bg.row.hover")))
                .child(crate::icons::icon(icon, 16.0, h(t, "text.secondary")))
                .on_click(cx.listener(move |this, _, window, cx| this.run(cmd, None, window, cx)))
        };
        bar = bar.child(icon_button("compose", "square-pen", "Compose", "fini.compose", cx));
        bar = bar.child(icon_button("agents", "bot", "Agent activity", "fini.window.agent_activity", cx));
        if m.shared.borrow().mailbox.agents_paused {
            bar = bar.child(div().id("agents-paused").debug_selector(|| "agents-paused".into()).role(Role::Status).aria_label("Agents paused").child(label(t, "Agents paused", "warning.text", "font.footer")));
        }
        bar.into_any_element()
    }

    fn divider(&self, t: &Theme, col: Column, cx: &mut Context<Self>) -> AnyElement {
        let name = match col {
            Column::Sidebar => "divider-sidebar",
            _ => "divider-list",
        };
        // The divider takes no layout width: the design's columns meet edge to
        // edge with a 1 pt line between them (D133). The 8 pt drag handle and
        // the line sit over the boundary.
        let handle = div()
            .id(name)
            .debug_selector(move || name.to_string())
            .role(Role::Splitter)
            .aria_label(if col == Column::Sidebar { "Sidebar divider" } else { "List divider" })
            .absolute()
            .top_0()
            .left(px(-DIVIDER_HIT / 2.0))
            .w(px(DIVIDER_HIT))
            .h_full()
            .cursor_col_resize()
            .flex()
            .justify_center()
            .child(div().w(px(1.)).h_full().bg(h(t, if t.high_contrast { "text.secondary" } else { "border.subtle" })))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count >= 2 {
                        this.model.layout.reset(col);
                        this.drag = None;
                    } else {
                        this.drag = Some((col, f32::from(e.position.x), this.model.layout.width(col)));
                    }
                    cx.notify();
                }),
            );
        div().relative().w(px(0.)).flex_none().h_full().child(handle).into_any_element()
    }

    /// The raw source view is open: it takes the list and reader columns
    /// (window-metadata-and-raw-source, D142).
    fn raw_open(&self) -> bool {
        crate::areas::area_ref::<crate::reader::ReaderArea>(&self.model).is_some_and(|a| a.state.borrow().raw.is_some())
            // The design capture opens it before the reader has drawn.
            || (crate::reader::shared().borrow().raw_on_open && self.model.focused_thread().is_some())
    }

    fn columns(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let m = &self.model;
        let mode = m.mode();
        let mut row = div().size_full().flex();
        let sw = m.layout.sidebar_drawn(m.width);
        // The Calendar takes the list's and the reader's place.
        let calendar = m.view == View::Calendar;
        let raw = self.raw_open() && !calendar;
        if mode == Mode::Stacked {
            let pane = if calendar {
                crate::views::calendar::pane(self, t, m.width - sw, cx)
            } else if m.stacked_open || raw { self.reader(t, cx) } else { self.list_column(t, cx).into_any_element() };
            if sw > 0.0 {
                let rail = m.layout.mode_ignoring_reader(m.width) == Mode::IconRail;
                row = row.child(self.sidebar(t, sw, rail, cx));
                if !rail {
                    row = row.child(self.divider(t, Column::Sidebar, cx));
                }
            }
            return row.child(div().debug_selector(|| "stacked".into()).flex_1().min_w_0().h_full().child(pane)).into_any_element();
        }
        if sw > 0.0 {
            row = row.child(self.sidebar(t, sw, mode == Mode::IconRail, cx));
            if mode == Mode::ThreePane {
                row = row.child(self.divider(t, Column::Sidebar, cx));
            }
        }
        if calendar {
            return row.child(div().flex_1().min_w_0().h_full().child(crate::views::calendar::pane(self, t, m.width - sw, cx))).into_any_element();
        }
        if raw {
            return row.child(div().debug_selector(|| "raw-full".into()).flex_1().min_w_0().h_full().child(self.reader(t, cx))).into_any_element();
        }
        match m.layout.reader {
            ReaderPosition::Right => {
                row = row
                    .child(div().w(px(m.layout.list_width)).flex_none().h_full().child(self.list_column(t, cx)))
                    .child(self.divider(t, Column::List, cx))
                    .child(div().flex_1().min_w_0().h_full().child(self.reader(t, cx)));
            }
            ReaderPosition::Below => {
                row = row.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(div().h(px(m.height * 0.45)).child(self.list_column(t, cx)))
                        .child(div().h(px(1.)).bg(h(t, "border.subtle")))
                        .child(div().flex_1().child(self.reader(t, cx))),
                );
            }
            ReaderPosition::Off => row = row.child(div().flex_1().child(self.list_column(t, cx))),
        }
        row.into_any_element()
    }

    fn sidebar(&self, t: &Theme, w: f32, rail: bool, cx: &mut Context<Self>) -> AnyElement {
        // Layout from the design frame (docs/design/tree/window-unified-inbox-light.json,
        // "Sidebar"): 20/12 padding, sections 24 apart, rows 6/8 with 10 gap, radius 6.
        let mut col = div()
            .id("sidebar")
            .debug_selector(|| if rail { "icon-rail".into() } else { "sidebar".into() })
            .role(Role::Navigation)
            .aria_label("Sidebar")
            .w(px(w))
            .flex_none()
            .h_full()
            .bg(h(t, "bg.sidebar"))
            .flex()
            .flex_col()
            .px(px(if rail { 6.0 } else { 12.0 }))
            .py(px(20.))
            .overflow_hidden()
            .when(self.model.focus == Pane::Sidebar, |d| d.border_2().border_color(t.accent_hsla(AccentRole::FocusRing)));
        let (counts, critical, all_accounts) = self.model.sidebar_figures();
        let entries = self.model.sidebar();
        let ui = t.font("font.ui").family;
        let mono = t.font("font.mono");
        let text = |s: String, color: Hsla, size: f32, weight: f32| div().font_family(ui).text_size(px(size)).line_height(px((size * 1.21).round())).font_weight(gpui::FontWeight(weight)).text_color(color).child(s);
        let heading = |s: &str| div().pb(px(10.)).child(text(s.to_uppercase(), h(t, "text.tertiary"), 11.0, 600.0).probe(format!("sidebar-heading-{}", slug(s)))).into_any_element();
        if !rail {
            // Brand row: app name and what is left to triage in the inbox.
            let left = counts.first().cloned().flatten().unwrap_or_else(|| "0".into());
            col = col.child(
                div()
                    .debug_selector(|| "sidebar-brand".into())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .child(text("Fini".into(), h(t, "text.primary"), 15.0, 700.0).probe("sidebar-app-name"))
                    .child(text(format!("{left} left"), h(t, "text.tertiary"), 12.0, 400.0).probe("sidebar-left")),
            );
            col = col.child(div().h(px(24.)).flex_none());
            col = col.child(heading("Views"));
        }
        let mut accounts_started = false;
        for (i, (label_text, view)) in entries.into_iter().enumerate() {
            let account_id = if view.is_none() { self.model.sidebar_account(i) } else { None };
            let selected = account_id.as_ref().map_or_else(|| self.model.sidebar_lit(view.as_ref()), |a| self.model.filter.contains(a));
            let account = account_id.is_some();
            let heading_row = view.is_none() && !account;
            let count = counts.get(i).cloned().flatten();
            let crit = (view == Some(View::Inbox) && critical > 0).then_some(critical);
            let aria = match (count.clone(), crit) {
                (Some(n), _) if view == Some(View::Outbox) => format!("{label_text}, {n} waiting to send"),
                (Some(n), _) if view == Some(View::Screener) => format!("{label_text}, {n} waiting"),
                (Some(n), _) if view == Some(View::Calendar) => format!("{label_text}, {n} waiting for your answer"),
                (Some(n), Some(c)) => format!("{label_text}, {n} unread, {c} critical"),
                (Some(n), None) => format!("{label_text}, {n} unread"),
                _ => label_text.clone(),
            };
            if account && !accounts_started && !rail {
                accounts_started = true;
                // ACCOUNTS: "All accounts" clears the account filter.
                col = col.child(div().h(px(24.))).child(heading("Accounts")).child(
                    div()
                        .id("sidebar-all-accounts")
                        .debug_selector(|| "sidebar-all-accounts".into())
                        .role(Role::Link)
                        .aria_label(all_accounts.as_ref().map_or("All accounts".into(), |n| format!("All accounts, {n} unread")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(8.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .hover(|d| d.bg(h(t, "bg.row.hover")))
                        .child(crate::icons::icon("layers", 15.0, h(t, "text.secondary")))
                        .child(div().flex_1().child(text("All accounts".into(), h(t, "text.secondary"), 13.0, 400.0).probe("sidebar-label-all-accounts")))
                        .child(match self.cmd_hints.then(|| self.model.shared.borrow().keymap.shortcut_label("fini.account.all")).flatten() {
                            Some(k) => div().debug_selector(|| "sidebar-hint-all-accounts".into()).child(text(k, h(t, "text.tertiary"), 12.0, 400.0).font_family(mono.family.clone())),
                            None => text(all_accounts.clone().unwrap_or_default(), h(t, "text.tertiary"), 12.0, 400.0),
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.model.filter.clear();
                            this.after_change(window, cx);
                        })),
                );
            }
            if heading_row {
                if !rail {
                    col = col.child(div().h(px(24.))).child(div().id(("sidebar-row", i)).debug_selector(move || format!("sidebar-row-{i}")).role(Role::Heading).aria_label(aria).child(heading(&label_text)));
                }
                continue;
            }
            if view == Some(View::Calendar) && !rail {
                col = col.child(div().h(px(24.))).child(heading("Calendar"));
            }
            let (icon, indent, short) = match &view {
                Some(View::Inbox) => (Some("inbox"), 8.0, "Inbox".to_string()),
                Some(View::Important) => (Some("zap"), 22.0, "Important".into()),
                Some(View::Other) => (Some("layers-2"), 22.0, "Other".into()),
                Some(View::Notifications) => (Some("bell"), 36.0, "Notifications".into()),
                Some(View::Marketing) => (Some("megaphone"), 36.0, "Marketing".into()),
                Some(View::Screener) => (Some("user-check"), 8.0, "Screener".into()),
                Some(View::Starred) => (Some("star"), 8.0, "Starred".into()),
                Some(View::Sent) => (Some("send"), 8.0, "Sent".into()),
                Some(View::Snoozed) => (Some("alarm-clock"), 8.0, "Snoozed".into()),
                Some(View::Muted) => (Some("bell-off"), 8.0, "Muted".into()),
                Some(View::Outbox) => (Some("clock-4"), 8.0, "Outbox".into()),
                Some(View::AgentDrafts) => (Some("sparkles"), 8.0, "Agent drafts".into()),
                Some(View::Search(_)) => (Some("search"), 8.0, label_text.clone()),
                Some(View::Calendar) => (Some("calendar"), 8.0, "Calendar".into()),
                _ => (None, 8.0, label_text.clone()),
            };
            // ⌘ held: the key that reaches this row, from the live keymap (D161).
            let hint = if self.cmd_hints { sidebar_hint(&self.model.shared.borrow(), account_id.as_ref(), view.as_ref()) } else { None };
            let fg = if selected { h(t, "text.primary") } else { h(t, "text.secondary") };
            // Accounts by id, views by name (the parity manifests' selectors).
            let item = match (&account_id, &view) {
                (Some(a), _) => a.as_str().to_string(),
                (None, Some(v)) => slug(&v.title()),
                (None, None) => slug(&label_text),
            };
            let item_sel = format!("sidebar-item-{item}");
            let mut row = div()
                .id(("sidebar-row", i))
                .debug_selector(move || item_sel.clone())
                .role(Role::Link)
                .aria_label(aria)
                .aria_selected(selected)
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(if rail { 8.0 } else { indent }))
                .pr(px(8.))
                .py(px(if account { 7.0 } else { 6.0 }))
                .mb(px(2.))
                .rounded(px(6.))
                .when(selected, |d| d.bg(if self.model.focus == Pane::Sidebar { t.row_selected(true) } else { h(t, "bg.row.hover") }))
                .when(!selected, |d| d.hover(|d| d.bg(h(t, "bg.row.hover"))));
            if let Some(a) = account_id.as_ref() {
                let open = self.model.expanded_accounts.contains(a);
                let color = self.model.shared.borrow().mailbox.account(a).map(|e| e.color).unwrap_or(0);
                row = row.child(div().size(px(8.)).rounded_full().flex_none().bg(crate::theme::to_hsla(t.account_color(color))));
                if !rail {
                    // The triangle follows the name and is as high as the row; the
                    // rest of the row, the name too, is the account filter's.
                    let triangle = div()
                        .id(("sidebar-disclosure", i))
                        .debug_selector(move || format!("sidebar-disclosure-{i}"))
                        .role(Role::DisclosureTriangle)
                        .aria_label(format!("Show folders of {label_text}"))
                        .aria_expanded(open)
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(22.))
                        .h(px(30.))
                        .my(px(-7.))
                        .child(crate::icons::icon(if open { "chevron-down" } else { "chevron-right" }, 12.0, h(t, "text.tertiary")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.model.click_disclosure(i);
                            this.after_change(window, cx);
                        }));
                    // A long name gives way; what follows it never does.
                    let (name, auth) = label_text.strip_suffix(AUTH_MARK).map_or((label_text.as_str(), None), |n| (n, Some(AUTH_MARK.trim_start())));
                    let word = |s: &str| text(s.to_string(), fg, 13.0, if selected { 600.0 } else { 400.0 }).whitespace_nowrap();
                    let auth = auth.map(|a| word(a).flex_none().pl(px(4.)).debug_selector(move || format!("sidebar-auth-{i}")));
                    let name = word(name).min_w_0().overflow_hidden().text_ellipsis().probe(format!("sidebar-label-{item}"));
                    row = row.child(div().flex_1().min_w_0().flex().items_center().child(name).children(auth).child(triangle));
                }
            } else {
                if let Some(name) = icon {
                    row = row.child(crate::icons::icon(name, 14.0, fg));
                }
                if !rail {
                    // One line, always: the label never reflows when the count's slot
                    // shows a hint instead (D161).
                    row = row.child(div().flex_1().min_w_0().overflow_hidden().child(text(short, fg, 13.0, if selected { 600.0 } else { 400.0 }).whitespace_nowrap().probe(format!("sidebar-label-{item}"))));
                }
            }
            if !rail {
                if let Some(c) = crit {
                    // The Critical chip (REQ-WIN-03, D129): the count on the Inbox row.
                    row = row.child(
                        div()
                            .id("critical-chip")
                            .debug_selector(|| "critical-chip".into())
                            .role(Role::Button)
                            .aria_label(format!("{c} Critical"))
                            .px(px(5.))
                            .rounded(px(RADIUS_CHIP))
                            .bg(h(t, "bg.critical.tint"))
                            .child(div().debug_selector(move || format!("sidebar-critical-{i}")).child(text(c.to_string(), h(t, "critical.text"), 12.0, 400.0)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.model.click_critical_chip();
                                this.after_change(window, cx);
                            })),
                    );
                }
                // One slot at the row's end: the count, or under ⌘ the hint
                // (D161). The label is flex_1, so nothing else moves.
                if let Some(k) = hint {
                    let hint_sel = format!("sidebar-hint-{item}");
                    row = row.child(div().debug_selector(move || hint_sel.clone()).child(text(k, h(t, "text.tertiary"), 12.0, 400.0).font_family(mono.family.clone())));
                } else if let Some(n) = count {
                    let color = if selected { t.accent_hsla(AccentRole::Link) } else { h(t, "text.tertiary") };
                    row = row.child(div().debug_selector(move || format!("sidebar-count-{i}")).child(text(n, color, 12.0, 400.0).probe(format!("sidebar-countv-{item}"))));
                }
            }
            row = row.on_click(cx.listener(move |this, _, window, cx| {
                this.model.click_sidebar(i);
                this.after_change(window, cx);
            }));
            col = col.child(row);
            // The next meeting, under the Calendar row (REQ-WIN-27).
            let next = (view == Some(View::Calendar) && !rail).then(|| crate::views::calendar::next_row(self.model.shared.borrow().clock_ms())).flatten();
            if let Some((entry, name, sub)) = next {
                let line = |s: String, c: &str, size: f32| text(s, h(t, c), size, 400.0).whitespace_nowrap().overflow_hidden().text_ellipsis();
                col = col.child(
                    div()
                        .id("sidebar-next-meeting")
                        .debug_selector(|| "sidebar-next-meeting".into())
                        .role(Role::Link)
                        .aria_label(format!("{name}, {sub}"))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .pl(px(32.))
                        .pr(px(4.))
                        .pt(px(4.))
                        .pb(px(2.))
                        .rounded(px(6.))
                        .hover(|d| d.bg(h(t, "bg.row.hover")))
                        .child(line(name, "text.secondary", 12.0).probe("sidebar-next-label"))
                        .child(line(sub, "text.tertiary", 11.0).probe("sidebar-next-sub"))
                        .on_click(cx.listener(move |this, _, window, cx| crate::views::calendar::open_next(this, entry, window, cx))),
                );
            }
        }
        if !rail {
            col = col.child(self.agents_card(t, cx));
        }
        col.into_any_element()
    }

    /// AGENTS: one card per agent, from the inbox design frame (D135). Absent
    /// when no agent is connected or waiting for review.
    fn agents_card(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.model.shared.borrow().mailbox.agents.clone();
        if agents.is_empty() {
            return div().into_any_element();
        }
        let mut sec = div()
            .debug_selector(|| "sidebar-agents".into())
            .flex()
            .flex_col()
            .pt(px(24.))
            .child(div().pb(px(10.)).child(txt(t, "AGENTS", 11.0, 600.0, h(t, "text.tertiary"))));
        for (k, a) in agents.into_iter().enumerate() {
            let mut card = div()
                .id(("agent-card", k))
                .debug_selector(move || format!("agent-card-{k}"))
                .role(Role::Group)
                .aria_label(format!("{}: {}", a.name, a.summary))
                .flex()
                .flex_col()
                .gap(px(6.))
                // The design strokes inside the card: pad 1 pt less.
                .p(px(9.))
                .rounded(px(8.))
                .border_1()
                .border_color(h(t, "border.subtle"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().size(px(7.)).rounded_full().bg(h(t, if a.live { "success.text" } else { "text.tertiary" })))
                        .child(txt(t, a.name.clone(), 12.0, 600.0, h(t, "text.primary"))),
                )
                .child(div().font_family(t.font("font.ui").family).text_size(px(12.)).line_height(px(17.)).text_color(h(t, "text.secondary")).child(a.summary.clone()));
            if a.to_review > 0 {
                let n = a.to_review;
                card = card.child(
                    div()
                        .id(("agent-review", k))
                        .debug_selector(move || format!("agent-review-{k}"))
                        .role(Role::Link)
                        .aria_label(format!("Review {n} agent action{}", if n == 1 { "" } else { "s" }))
                        .cursor_pointer()
                        .child(txt(t, format!("Review {n} agent action{} →", if n == 1 { "" } else { "s" }), 12.0, 400.0, t.accent_hsla(AccentRole::Link)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.model.run("fini.window.agent_activity");
                            this.after_change(window, cx);
                        })),
                );
            }
            sec = sec.child(card);
        }
        sec.into_any_element()
    }

    /// The first area that draws `slot`, if any.
    fn area_slot(&self, slot: crate::areas::Slot, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.model.areas.iter().find_map(|a| a.render(slot, &self.model, cx))
    }

    fn list(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(e) = self.area_slot(crate::areas::Slot::List, cx) {
            return e;
        }
        let m = &self.model;
        if let (Some(lines), Some(card)) = (m.empty_state(), m.empty_card()) {
            // An empty list keeps its top bar, the card under it (D169): the
            // filter that emptied it stays in reach.
            let card = self.empty_card(t, lines, card, cx);
            // A search keeps its tabs, operators and account chips.
            let header = crate::areas::area_ref::<crate::search::SearchArea>(m).and_then(|a| crate::views::search::list_header(a, m, cx));
            return match header.or_else(|| self.list_tabs(t, cx)) {
                Some(tabs) => div().debug_selector(|| "list".into()).size_full().flex().flex_col().child(tabs).child(div().flex_1().min_h_0().child(card)).into_any_element(),
                None => card,
            };
        }
        let rows = m.list();
        let n = rows.len();
        // Critical mail is in the band only (P5): band rows are the band
        // card's lines, never list items, and always lead the rows.
        let nb = rows.iter().take_while(|r| r.critical_band).count();
        let row_h = t.metrics().list_row_height;
        let focused_list = m.focus == Pane::List;
        let list = uniform_list(
            "thread-rows",
            n - nb,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let t = this.theme();
                let rows = this.model.list();
                let nb = rows.iter().take_while(|r| r.critical_band).count();
                let range = range.start + nb..range.end + nb;
                // Search results the mailbox never synced draw from the provider's row.
                let hits = crate::search::view_hits(&mut this.model);
                range
                    .filter_map(|i| rows.get(i).cloned().map(|r| (i, r)))
                    .map(|(i, r)| this.row(&t, i, &r, hits.get(&r.thread), row_h, focused_list, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list_scroll)
        .flex_1()
        .min_h_0();
        let band = &rows[..nb];
        // An empty band collapses to one "No critical mail" line over every
        // inbox view, so the user knows it was checked (REQ-TRI-31). Like the
        // band card it sits outside the uniform list, which sizes every item
        // like its first (the 0.1.7 overlap).
        let no_critical = band.is_empty() && m.thread.is_none() && m.view.is_inbox_view() && !matches!(m.view, View::Search(_));
        // The Screener's cursor row grows its decision chips, so its rows are
        // not uniform; a new-senders list is short enough to lay out whole.
        let list = if matches!(m.view, View::Screener | View::ScreenedOut) {
            let mut col = div().id("screener-rows").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(px(2.));
            for (i, r) in rows.iter().enumerate().skip(nb) {
                col = col.child(self.row(t, i, r, None, row_h, focused_list, cx));
            }
            col.into_any_element()
        } else if m.view == View::Allowed {
            // Every allowed sender, seeded from 24 months of mail: thousands,
            // so the list stays virtual, each row one height (D171).
            uniform_list(
                "allowed-rows",
                n,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let t = this.theme();
                    let rows = this.model.list();
                    range.filter_map(|i| rows.get(i).cloned().map(|r| (i, r))).map(|(i, r)| this.allowed_row(&t, i, &r, focused_list, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.list_scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        } else {
            list.into_any_element()
        };
        div()
            .id("thread-list")
            .debug_selector(|| "list".into())
            .role(Role::List)
            .aria_label(format!("{} threads", n))
            .size_full()
            .flex()
            .flex_col()
            .when_some(self.list_tabs(t, cx), |d, e| d.child(e))
            .when_some(crate::areas::area_ref::<crate::search::SearchArea>(m).and_then(|a| crate::views::search::list_header(a, m, cx)), |d, e| d.child(e))
            .child(
                div()
                    .debug_selector(|| "list-rows".into())
                    .flex_1()
                    .min_h_0()
                    .px(px(8.))
                    .pt(px(6.))
                    .flex()
                    .flex_col()
                    .when(!band.is_empty(), |d| d.child(self.critical_band(t, band, cx)))
                    .when(no_critical, |d| d.child(self.no_critical(t)))
                    .child(list),
            )
            .child(self.list_footer(t))
            .into_any_element()
    }

    /// The top bar over a list. Over every mail list it only filters that
    /// list, All or Unread, and never goes to another sidebar row (D169).
    /// The Critical lane keeps Critical / Waiting on you / Done today (D139)
    /// and the Screener New senders / Allowed / Blocked (window-screener
    /// frame, D138). A tab with no action is inert.
    fn list_tabs(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = &self.model;
        let s = m.shared.borrow();
        let mb = &s.mailbox;
        let (active, tabs): (usize, Vec<(Option<Tab>, &str, usize)>) = match m.view {
            ref v if v.has_read_filter() => (
                usize::from(m.unread_only),
                // All carries no count; Unread counts the list's unread mail,
                // the number on its sidebar row.
                vec![(Some(Tab::Read(false)), "All", 0), (Some(Tab::Read(true)), "Unread", mb.unread_in(v, &m.filter))],
            ),
            View::Critical => (
                0,
                vec![
                    (Some(Tab::View(View::Critical)), "Critical", mb.count(&View::Critical, &m.filter)),
                    (None, "Waiting on you", mb.critical_waiting),
                    (None, "Done today", mb.critical_done_today),
                ],
            ),
            // New senders counts the senders waiting, read or unread; Allowed
            // has no count, since it only grows; Blocked counts its threads (D171).
            View::Screener | View::Allowed | View::ScreenedOut => (
                match m.view {
                    View::Screener => 0,
                    View::Allowed => 1,
                    _ => 2,
                },
                vec![
                    (Some(Tab::View(View::Screener)), "New senders", mb.screener_senders(&m.filter)),
                    (Some(Tab::View(View::Allowed)), "Allowed", 0),
                    (Some(Tab::View(View::ScreenedOut)), "Blocked", mb.count(&View::ScreenedOut, &m.filter)),
                ],
            ),
            _ => return None,
        };
        let mut row = div().flex().items_end().gap(px(20.)).px(px(20.)).pt(px(16.));
        for (k, (v, name, count)) in tabs.into_iter().enumerate() {
            let on = k == active;
            let label_color = if on { h(t, "text.primary") } else { h(t, "text.secondary") };
            let count_color = if on { t.accent_hsla(AccentRole::Link) } else { h(t, "text.tertiary") };
            row = row.child(
                div()
                    .id(("list-tab", k))
                    .debug_selector(move || format!("list-tab-{k}"))
                    .role(Role::Tab)
                    .aria_label(if count > 0 { format!("{name}, {count}") } else { name.to_string() })
                    .aria_selected(on)
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(txt(t, name, 13.0, if on { 600.0 } else { 400.0 }, label_color).probe(format!("list-tab-label-{k}")))
                            .when(count > 0, |d| d.child(txt(t, count.to_string(), 12.0, 400.0, count_color).probe(format!("list-tab-count-{k}")))),
                    )
                    .child(div().h(px(2.)).when(on, |d| d.bg(t.accent_hsla(AccentRole::Link))))
                    .when_some(v, |d, v| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            match &v {
                                Tab::View(v) => this.model.go(v.clone()),
                                Tab::Read(unread) => this.model.set_unread_only(*unread),
                            }
                            this.after_change(window, cx);
                        }))
                    }),
            );
        }
        drop(s);
        let mono = t.font("font.mono").family;
        Some(
            div()
                .debug_selector(|| "list-header".into())
                .h(px(46.))
                .flex_none()
                .flex()
                .justify_between()
                .items_end()
                .pr(px(20.))
                .border_b_1()
                .border_color(h(t, "border.subtle"))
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
                        .child(crate::icons::icon("search", 14.0, h(t, "text.tertiary")))
                        .child(div().font_family(mono).text_size(px(11.)).text_color(h(t, "text.tertiary")).child("/")),
                )
                .into_any_element(),
        )
    }

    /// The Critical band (03): a tinted card listing the Critical threads.
    fn critical_band(&self, t: &Theme, band: &[crate::state::mailbox::Row], cx: &mut Context<Self>) -> AnyElement {
        let s = self.model.shared.borrow();
        let mb = &s.mailbox;
        let mut card = div()
            .id("critical-band")
            .debug_selector(|| "critical-band".into())
            .role(Role::Group)
            .aria_label(format!("Critical, {}", band.len()))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            // The frame strokes the 3 pt bar inside the card: content starts
            // 12 pt from the card's edge, not 12 pt past the bar.
            .pl(px(9.))
            .pr(px(12.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(h(t, "bg.critical.tint"))
            .border_l(px(3.))
            .border_color(h(t, "critical.bar"))
            .cursor_pointer()
            // The band opens out into the Critical lane (D139).
            .on_click(cx.listener(|this, _, window, cx| {
                this.model.go(View::Critical);
                this.after_change(window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(crate::icons::icon("triangle-alert", 13.0, t.accent_hsla(AccentRole::Link)))
                    .child(txt(t, format!("CRITICAL · {}", band.len()), 11.0, 700.0, t.accent_hsla(AccentRole::Link)).probe("critical-band-title")),
            );
        // The cursor on a band line: that line is the open thread (P5).
        let on = (self.model.thread.is_none()).then_some(self.model.cursor);
        for (k, r) in band.iter().enumerate() {
            let unscreened = mb.awaiting_screen(&r.thread);
            let selected = on == Some(k);
            let sender = mb.row_mail(&self.model.view, r).map(|m| m.from.name.clone().unwrap_or_else(|| m.from.email.clone())).unwrap_or_default();
            let subject = mb.thread(&r.thread).map(|t| t.subject.clone()).unwrap_or_default();
            let color = mb.account(&r.account).map(|a| a.color).unwrap_or(0);
            card = card.child(
                div()
                    .id(("band-row", k))
                    .debug_selector(move || format!("band-row-{k}"))
                    .role(Role::ListItem)
                    .aria_label(format!("{sender} — {subject}"))
                    .aria_selected(selected)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().size(px(7.)).rounded_full().flex_none().bg(crate::theme::to_hsla(t.account_color(color))))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(txt(t, format!("{sender} — {subject}"), 12.0, if selected { 600.0 } else { 400.0 }, h(t, "text.primary")).probe(format!("band-text-{k}"))))
                    .when(unscreened, |d| {
                        d.child(
                            div()
                                .debug_selector(move || format!("band-new-sender-{k}"))
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(h(t, "critical.bar"))
                                .child(txt(t, "New sender", 11.0, 500.0, h(t, "critical.text"))),
                        )
                    }),
            );
        }
        card.into_any_element()
    }

    /// The collapsed Critical band: one quiet line, no taller than a row (REQ-TRI-31).
    fn no_critical(&self, t: &Theme) -> AnyElement {
        let text = crate::inbox::present::NO_CRITICAL;
        div()
            .id("no-critical")
            .debug_selector(|| "no-critical".into())
            .role(Role::Label)
            .aria_label(text)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(6.))
            .child(crate::icons::icon("circle-check", 12.0, h(t, "text.tertiary")))
            .child(txt(t, text, 11.0, 500.0, h(t, "text.tertiary")))
            .into_any_element()
    }

    /// The empty list as the frame window-empty-loading-offline-states draws
    /// it (D149): centred eyebrow, icon, title, sentence and buttons, with
    /// 03's sync lines (REQ-WIN-19) quiet underneath.
    fn empty_card(&self, t: &Theme, lines: Vec<String>, card: crate::views::main::model::EmptyCard, cx: &mut Context<Self>) -> AnyElement {
        use crate::views::main::model::EmptyKind;
        let (icon, color) = match card.kind {
            EmptyKind::Clear => ("circle-check", h(t, "success.text")),
            EmptyKind::Loading => ("loader", h(t, "text.secondary")),
            EmptyKind::Offline => ("wifi-off", h(t, "warning.text")),
            EmptyKind::AuthExpired => ("key-round", h(t, "critical.text")),
            EmptyKind::NoResults => ("search", h(t, "text.secondary")),
        };
        let mono = t.font("font.mono").family;
        let mut buttons = div().flex().gap(px(8.)).justify_center().pt(px(6.));
        for (k, (text, key, cmd, arg)) in card.actions.into_iter().enumerate() {
            let primary = k == 0 && card.kind == EmptyKind::AuthExpired;
            let (bg, fg) = if primary { (t.accent_hsla(AccentRole::DefaultButton), h(t, "accent.on")) } else { (h(t, "bg.row.hover"), h(t, "text.primary")) };
            buttons = buttons.child(
                div()
                    .id(("empty-action", k))
                    .debug_selector(move || format!("empty-action-{k}"))
                    .role(Role::Button)
                    .aria_label(text.clone())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .bg(bg)
                    .child(txt(t, text, 12.0, 600.0, fg))
                    .when(!key.is_empty(), |d| d.child(div().font_family(mono.clone()).text_size(px(10.)).text_color(fg.opacity(0.6)).child(key)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run(&cmd, arg.as_deref(), window, cx);
                    })),
            );
        }
        let footer = card.footer.join(" · ");
        div()
            .id("empty-state")
            .debug_selector(|| "empty-state".into())
            .role(Role::Group)
            .aria_label(lines.join(", "))
            .size_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(32.))
            .child(
                div()
                    .debug_selector(|| "empty-card".into())
                    .max_w(px(280.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(txt(t, card.eyebrow, 11.0, 600.0, h(t, "text.secondary")))
                    .child(crate::icons::icon(icon, 30.0, color))
                    .child(txt(t, card.title, 17.0, 600.0, h(t, "text.primary")))
                    .child(div().text_center().child(txt(t, card.body, 13.0, 400.0, h(t, "text.secondary")).line_height(px(20.))))
                    .child(buttons)
                    .when(!footer.is_empty(), |d| d.child(div().pt(px(14.)).text_center().child(txt(t, footer, 11.0, 400.0, h(t, "text.tertiary"))))),
            )
            .into_any_element()
    }

    /// The footer's words over a mail list.
    pub fn footer_counts(&self) -> String {
        let m = &self.model;
        let s = m.shared.borrow();
        let of = |v| s.mailbox.count(&v, &m.filter);
        format!("{} important · {} other", of(View::Important), of(View::Other))
    }

    /// The line under the list: the inbox split and the count in view.
    fn list_footer(&self, t: &Theme) -> AnyElement {
        let m = &self.model;
        let s = m.shared.borrow();
        let search = crate::areas::area_ref::<crate::search::SearchArea>(m).and_then(|a| {
            let q = a.query_of(&m.view)?;
            let kinds: Vec<_> = a.merges.get(&q).map(|mg| mg.accounts.keys().filter_map(|id| s.mailbox.account(id).map(|x| x.account.provider)).collect()).unwrap_or_default();
            Some(crate::search::footer_line(a, &q, &kinds))
        });
        // The Allowed tab counts its senders (D171, window-screener-allowed).
        let search = search.or_else(|| {
            (m.view == View::Allowed).then(|| match s.mailbox.allowed_senders(&m.filter) {
                1 => "1 allowed sender".to_string(),
                n => format!("{n} allowed senders"),
            })
        });
        div()
            .debug_selector(|| "list-footer".into())
            .flex_none()
            .px(px(20.))
            .pt(px(11.))
            .pb(px(12.))
            .border_t_1()
            .border_color(h(t, "border.subtle"))
            .child(txt(t, search.unwrap_or_else(|| self.footer_counts()), 12.0, 400.0, h(t, "text.tertiary")).probe("list-footer-text"))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn row(&self, t: &Theme, i: usize, r: &crate::state::mailbox::Row, hit: Option<&crate::search::source::Hit>, row_h: f32, focused_list: bool, cx: &mut Context<Self>) -> AnyElement {
        let m = &self.model;
        let s = m.shared.borrow();
        let mb = &s.mailbox;
        let msg = mb.row_mail(&m.view, r);
        // A provider-only search result (older mail never synced): its row data.
        let remote = hit.filter(|_| mb.thread(&r.thread).is_none());
        let sender = match remote {
            Some(h) => hit_sender(&h.from),
            None => msg.map(|m| m.from.name.clone().unwrap_or_else(|| m.from.email.clone())).unwrap_or_default(),
        };
        let subject = match remote {
            Some(h) => h.subject.clone(),
            None => mb.thread(&r.thread).map(|t| t.subject.clone()).unwrap_or_default(),
        };
        let snippet = match remote {
            Some(h) => h.snippet.clone(),
            None => msg.map(|m| m.snippet.clone()).unwrap_or_default(),
        };
        let date = match remote {
            Some(h) => Some(h.date_ms),
            // The time the list is sorted by: every message counts for it.
            None => mb.thread_messages(&r.thread).iter().map(|m| m.date_ms).max(),
        };
        let time = date.map(|d| crate::timefmt::list_time(d, s.clock_ms(), s.tz_offset_min)).unwrap_or_default();
        let acc = mb.account(&r.account);
        let name = acc.map(|a| a.name()).unwrap_or_default();
        let email = acc.map(|a| a.account.email.clone()).unwrap_or_default();
        let color = acc.map(|a| a.color).unwrap_or(0);
        let unread = mb.is_unread(&r.thread);
        let starred = mb.is_starred(&r.thread);
        // A paperclip for real files, a calendar for an invite (REQ-ATT-40, D181).
        let (paperclip, invite) = (mb.thread_has_files(&r.thread), mb.thread_has_invite(&r.thread));
        // The account stripe shows only when the list can hold mail from more
        // than one account (D170): one account in view needs no marker.
        let accounts_in_view = if m.filter.is_empty() { mb.accounts.len() } else { m.filter.len() };
        let stripe = accounts_in_view > 1;
        // Mail the rules could not clear as not critical (REQ-TRI-04's band takes the sure ones).
        let possibly_critical = !r.critical_band && remote.is_none() && mb.possibly_critical.contains(&r.thread);
        let has_draft = mb.thread_messages(&r.thread).iter().any(|m| m.labels.contains(&fini_core::label::Label::Draft));
        let aria = match remote {
            Some(_) => format!("{sender}, {subject}, {snippet}"),
            None => a11y::row_label(mb, &r.thread, msg),
        };
        let done_key = s.keymap.bindings_for("fini.done").into_iter().next().map(|b| b.keys.display(s.keymap.platform));
        // The Screener draws "Name <address>", the lane the sender would land
        // in, and on the cursor row the four decisions (window-screener, D138).
        // A critical row above the Screener's list is the band's, not a new sender's.
        let screener = matches!(m.view, View::Screener | View::ScreenedOut) && remote.is_none() && !r.critical_band;
        let blocked = m.view == View::ScreenedOut;
        let sender = match (screener, msg) {
            (true, Some(msg)) => match &msg.from.name {
                Some(n) if !n.eq_ignore_ascii_case(&msg.from.email) => format!("{n} <{}>", msg.from.email),
                _ => msg.from.email.clone(),
            },
            _ => sender,
        };
        let lane = screener.then(|| match mb.display_class(&r.thread) {
            _ if blocked => "Blocked",
            fini_core::MailClass::Notification => "Notification",
            fini_core::MailClass::Marketing => "Marketing",
            _ => "New",
        });
        // The reason chip: red "! Contract" on critical mail, a neutral chip
        // ("Failed", "Needs you") elsewhere (window-*-lane, D139).
        let tag = if remote.is_some() || screener {
            None
        } else {
            mb.tags.get(&r.thread).cloned().or_else(|| (m.view == View::Notifications && !r.critical_band && mb.is_important(&r.thread)).then(|| "Needs you".to_string()))
        };
        let critical_tag = tag.is_some() && mb.display_class(&r.thread) == fini_core::MailClass::Critical;
        let decisions: Vec<(usize, Option<String>, &'static str, &'static str)> = if screener && i == m.cursor {
            [
                ("fini.screener.allow", "Allow → Inbox"),
                ("fini.screener.allow_notifications", "Allow → Notifications"),
                ("fini.screener.allow_marketing", "Allow → Marketing"),
                ("fini.screener.block", "Block"),
            ]
            .into_iter()
            // A blocked sender is already blocked: Allow unblocks (D171).
            .filter(|(cmd, _)| !(blocked && *cmd == "fini.screener.block"))
            .enumerate()
            .map(|(k, (cmd, text))| {
                let key = s.keymap.bindings_for(cmd).into_iter().find(|b| b.context == "Screener").map(|b| b.keys.display(s.keymap.platform));
                (k, key, cmd, text)
            })
            .collect()
        } else {
            vec![]
        };
        drop(s);
        let (hl_subject, hl_snippet) = m.row_highlights(i);
        let cursor = i == m.cursor && !m.none_selected();
        let selected = cursor || m.selection.contains(&r.thread);
        let bg = if selected { Some(t.row_selected(focused_list)) } else { None };
        let metrics = t.metrics();
        let snippet_lines = metrics.snippet_lines;
        let mono = t.font("font.mono").family;
        // Unread at a glance (D170): an unread row's sender is 700 and its
        // subject 600, in text.primary; a read row fades, its sender regular
        // in text.secondary and its subject and snippet a step dimmer.
        let sender_tok = t.font(if unread { "font.list.sender.unread" } else { "font.list.sender" });
        let sender_color = if unread { h(t, "text.primary") } else { h(t, "text.secondary") };
        let sender_el = div()
            .font_family(sender_tok.family)
            .text_size(px(sender_tok.size))
            .line_height(px(sender_tok.line))
            .font_weight(gpui::FontWeight(sender_tok.weight as f32))
            .text_color(sender_color)
            .child(sender)
            .probe(format!("row-sender-{i}"));
        // The chips (lane, reason, possibly critical, draft) sit at the end of the
        // subject line, leaving the sender line to the sender and the time; Compact,
        // with no subject line, keeps them beside the sender.
        let has_chips = lane.is_some() || tag.is_some() || possibly_critical || has_draft;
        let chips = div()
            .debug_selector(move || format!("row-chips-{i}"))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .when_some(lane, |d, lane| {
                d.child(
                    div()
                        .debug_selector(move || format!("row-lane-{i}"))
                        .flex_none()
                        .px(px(6.))
                        .rounded(px(4.))
                        .bg(h(t, "bg.row.hover"))
                        .child(txt(t, lane, 11.0, 400.0, h(t, "text.secondary"))),
                )
            })
            .when_some(tag, |d, tag| {
                let (text, fg, bg) = if critical_tag { (format!("! {tag}"), h(t, "critical.text"), h(t, "bg.critical.tint")) } else { (tag, h(t, "text.secondary"), h(t, "bg.row.hover")) };
                d.child(div().debug_selector(move || format!("row-tag-{i}")).flex_none().px(px(6.)).rounded(px(4.)).bg(bg).child(txt(t, text, 11.0, 400.0, fg)))
            })
            .when(possibly_critical, |d| {
                d.child(
                    div()
                        .debug_selector(move || format!("row-possibly-critical-{i}"))
                        .flex_none()
                        .px(px(6.))
                        .rounded(px(4.))
                        .bg(h(t, "bg.critical.tint"))
                        .child(txt(t, "Possibly critical", 11.0, 400.0, h(t, "critical.text"))),
                )
            })
            .when(has_draft, |d| d.child(label(t, "Draft", "warning.text", "font.footer")));
        let chips_on_line1 = has_chips && snippet_lines == 0;
        let mut chips = Some(chips).filter(|_| has_chips);
        let line1 = div()
            .w_full()
            .h(px(sender_tok.line))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(sender_el))
            .when(chips_on_line1, |d| d.children(chips.take()))
            .child(div().flex_1())
            .when(starred, |d| d.child(crate::icons::icon("star", 13.0, t.accent_hsla(AccentRole::Link))))
            .when(invite, |d| d.child(div().debug_selector(move || format!("row-invite-{i}")).flex_none().child(crate::icons::icon("calendar", 12.0, h(t, "text.tertiary")))))
            .when(paperclip, |d| d.child(div().debug_selector(move || format!("row-paperclip-{i}")).flex_none().child(crate::icons::icon("paperclip", 12.0, h(t, "text.tertiary")))))
            // The time shares the sender's line box, so the two sit on one baseline.
            .child(
                div()
                    .font_family(t.font("font.ui").family)
                    .text_size(px(12.))
                    .line_height(px(sender_tok.line))
                    .font_weight(gpui::FontWeight(400.))
                    .text_color(h(t, "text.tertiary"))
                    .flex_none()
                    .child(time)
                    .probe(format!("row-time-{i}")),
            );
        // Every line ends in an ellipsis inside the row's padding: min_w_0 and
        // overflow_hidden all the way down, or a long subject pushes past the
        // column into the reader (Patrick, 0.1.9).
        let mut main = div().flex_1().min_w_0().overflow_hidden().flex().flex_col().child(line1);
        if snippet_lines > 0 {
            // The preview is the density's snippet lines (Settings › Appearance ›
            // Density: Compact 0, Comfortable 1, Roomy 2), clamped with an ellipsis.
            let snippet_el = label_hl(t, snippet, hl_snippet, if unread { "text.secondary" } else { "text.tertiary" }, "font.list.snippet").min_w_0().overflow_hidden().text_ellipsis();
            let snippet_el = if snippet_lines >= 2 { snippet_el.line_clamp(2) } else { snippet_el.whitespace_nowrap() };
            // The subject: 600 in text.primary when unread, regular in
            // text.secondary when read (D170).
            let subject_el = label_hl(t, subject, hl_subject, if unread { "text.primary" } else { "text.secondary" }, if unread { "font.list.subject.unread" } else { "font.list.subject" })
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .probe(format!("row-subject-{i}"));
            main = main
                .child(div().mt(px(metrics.list_line_gap)).w_full().min_w_0().flex().items_center().gap(px(8.)).child(subject_el).children(chips.take()))
                // The snippet runs to the content edge and ends in an ellipsis
                // there, not at a fixed fraction of the row (Patrick, 0.1.11;
                // D148's two-thirds cap withdrawn). A larger gap above it sets the
                // preview apart from the subject.
                .child(snippet_el.mt(px(metrics.list_snippet_gap)).w_full().probe(format!("row-snippet-{i}")));
        }
        // A hairline between unselected rows, from the text column to the right
        // padding; the selected card and the row just above it draw none.
        let divider = !selected && (m.cursor != i + 1 || m.none_selected());
        if !decisions.is_empty() {
            let mut chips = div().debug_selector(|| "screener-actions".into()).flex().flex_wrap().gap(px(8.)).pt(px(6.));
            for (k, key, cmd, text) in decisions {
                chips = chips.child(
                    div()
                        .id(("screener-action", k))
                        .debug_selector(move || format!("screener-action-{k}"))
                        .role(Role::Button)
                        .aria_label(text)
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .bg(h(t, "bg.sidebar"))
                        .border_1()
                        .border_color(h(t, "border.subtle"))
                        .when_some(key, |d, k| d.child(div().font_family(mono).text_size(px(10.)).text_color(h(t, "text.tertiary")).child(k)))
                        .child(txt(t, text, 12.0, 400.0, h(t, "text.primary")))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.model.put_cursor(i);
                            this.run(cmd, None, window, cx);
                        })),
                );
            }
            main = main.child(chips);
        }
        div()
            .id(("row", i))
            .debug_selector(move || format!("row-{i}"))
            .role(Role::ListItem)
            .aria_label(aria)
            .aria_selected(selected)
            .w_full()
            .when(!matches!(m.view, View::Screener | View::ScreenedOut), |d| d.h(px(row_h)))
            .flex_none()
            .overflow_hidden()
            // 12 pt inside the frame's inner stroke: the 1 pt border plus 11.
            .px(px(11.))
            // The density's padding, inside the 1 pt border (Compact 8, Comfortable 10,
            // Roomy 12): the stack under it adds up to the row height.
            .py(px((metrics.list_row_padding_y - 1.).max(0.)))
            .flex()
            .gap(px(12.))
            .items_start()
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            // An unread row sits on a faint accent tint, lighter than the
            // selected row's fill, which wins when the row is selected (D170).
            .when(unread && bg.is_none(), |d| d.bg(t.accent_hsla(AccentRole::UnreadRow)))
            .when_some(bg, |d, bg| d.bg(bg).border_color(h(t, "border.subtle")))
            .hover(|d| d.bg(h(t, "bg.row.hover")))
            // The account colour is a 3 pt stripe at the row's left edge (D170),
            // drawn only when more than one account is in view. Its hover
            // target is wider than the stripe and carries the name and
            // address as a tooltip (REQ-TRI-02).
            .when(stripe, |d| {
                d.child(
                    div()
                        .id(("acct", i))
                        .debug_selector(move || format!("account-short-{i}"))
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .bottom(px(0.))
                        .w(px(8.))
                        .tooltip(a11y::tooltip(t, if name == email { email.clone() } else { format!("{name} · {email}") }))
                        .child(
                            div()
                                .debug_selector(move || format!("account-marker-{i}"))
                                .absolute()
                                .left(px(0.))
                                .top(px(8.))
                                .bottom(px(8.))
                                .w(px(3.))
                                .rounded(px(2.))
                                .bg(crate::theme::to_hsla(t.account_color(color)))
                                .child(div().debug_selector(move || format!("row-stripe-{i}")).size_full()),
                        ),
                )
            })
            .child(
                div()
                    .w(px(10.))
                    .h(px(sender_tok.line))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    // The leading slot is the unread dot, in the accent, as
                    // other mail apps draw it (D170); a read row leaves it empty.
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.))
                            .when(unread, |d| d.child(
                                div().debug_selector(move || format!("row-unread-{i}")).size(px(8.)).rounded_full().bg(t.accent_hsla(AccentRole::UnreadDot)),
                                ),
                            ),
                    ),
            )
            .child(main)
            .when(divider, |d| {
                d.child(
                    div()
                        .debug_selector(move || format!("row-divider-{i}"))
                        .absolute()
                        // From the text column (the 1 pt border, 11 pt padding, the
                        // 10 pt gutter and its 12 pt gap) to the right padding.
                        .left(px(33.))
                        .right(px(11.))
                        .bottom(px(-1.))
                        .h(px(1.))
                        .bg(h(t, "border.subtle")),
                )
            })
            .when(cursor && snippet_lines > 0 && !screener, |d| {
                d.when_some(done_key, |d, k| {
                    d.child(
                        div()
                            .debug_selector(|| "row-done-hint".into())
                            .flex_none()
                            // The frame's 7 pt inset includes its inner stroke.
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(h(t, "border.subtle"))
                            .font_family(mono)
                            .text_size(px(11.))
                            .line_height(px(13.))
                            .text_color(h(t, "text.tertiary"))
                            .child(format!("{k} done")),
                    )
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if e.click_count >= 2 {
                        this.model.click_row(i, false);
                        this.run("fini.open_in_window", None, window, cx);
                    } else {
                        this.model.click_row(i, e.modifiers.platform);
                        this.after_change(window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.model.open_row_menu(i, (f32::from(e.position.x), f32::from(e.position.y)));
                    this.after_change(window, cx);
                }),
            )
            .into_any_element()
    }

    /// One allowed sender on the Screener's Allowed tab (D171): "Name
    /// <address>" and the lane their mail goes to, then how they were
    /// allowed; on the cursor row the moves and Block, with their keys. Every
    /// row is one height, so the list stays virtual.
    fn allowed_row(&self, t: &Theme, i: usize, r: &crate::state::mailbox::Row, focused_list: bool, cx: &mut Context<Self>) -> AnyElement {
        let m = &self.model;
        let s = m.shared.borrow();
        let Some(a) = s.mailbox.allowed_sender(r).cloned() else { return div().into_any_element() };
        let cursor = i == m.cursor;
        let who = match &a.name {
            Some(n) if !n.eq_ignore_ascii_case(&a.address()) => format!("{n} <{}>", a.address()),
            _ => a.address(),
        };
        let lane = a.lane.map(fini_triage::lane_name).unwrap_or("Sorted by rules");
        let how = if a.decided { "Allowed by you" } else { "From your mail history" };
        let moves: Vec<(usize, Option<String>, &'static str, String)> = if cursor {
            [
                ("fini.screener.allow", Some(fini_core::MailClass::Important)),
                ("fini.screener.allow_notifications", Some(fini_core::MailClass::Notification)),
                ("fini.screener.allow_marketing", Some(fini_core::MailClass::Marketing)),
                ("fini.screener.block", None),
            ]
            .into_iter()
            // No move to the lane they are in already.
            .filter(|(_, c)| c.is_none() || *c != a.lane)
            .enumerate()
            .map(|(k, (cmd, c))| {
                let key = s.keymap.bindings_for(cmd).into_iter().find(|b| b.context == "Screener").map(|b| b.keys.display(s.keymap.platform));
                let text = match c {
                    Some(c) => format!("Move → {}", fini_triage::lane_name(c)),
                    None => "Block".to_string(),
                };
                (k, key, cmd, text)
            })
            .collect()
        } else {
            vec![]
        };
        drop(s);
        let metrics = t.metrics();
        let sender_tok = t.font("font.list.sender.unread");
        let mono = t.font("font.mono").family;
        let row_h = metrics.list_row_padding_y * 2. + sender_tok.line + 6. + 24.;
        let selected = cursor || m.selection.contains(&r.thread);
        let bg = if selected { Some(t.row_selected(focused_list)) } else { None };
        let line1 = div()
            .w_full()
            .h(px(sender_tok.line))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(sender_tok.family)
                    .text_size(px(sender_tok.size))
                    .line_height(px(sender_tok.line))
                    .font_weight(gpui::FontWeight(sender_tok.weight as f32))
                    .text_color(h(t, "text.primary"))
                    .child(who)
                    .probe(format!("allowed-sender-{i}")),
            )
            .child(div().debug_selector(move || format!("allowed-lane-{i}")).flex_none().px(px(6.)).rounded(px(4.)).bg(h(t, "bg.row.hover")).child(txt(t, lane, 11.0, 400.0, h(t, "text.secondary"))));
        let line2 = if moves.is_empty() {
            div().h(px(24.)).flex().items_center().child(txt(t, how, 12.0, 400.0, h(t, "text.tertiary")).probe(format!("allowed-how-{i}")))
        } else {
            let mut chips = div().debug_selector(|| "allowed-actions".into()).h(px(24.)).flex().items_center().gap(px(8.));
            for (k, key, cmd, text) in moves {
                chips = chips.child(
                    div()
                        .id(("allowed-action", k))
                        .debug_selector(move || format!("allowed-action-{k}"))
                        .role(Role::Button)
                        .aria_label(text.clone())
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .bg(h(t, "bg.sidebar"))
                        .border_1()
                        .border_color(h(t, "border.subtle"))
                        .when_some(key, |d, k| d.child(div().font_family(mono).text_size(px(10.)).text_color(h(t, "text.tertiary")).child(k)))
                        .child(txt(t, text, 12.0, 400.0, h(t, "text.primary")))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.model.put_cursor(i);
                            this.run(cmd, None, window, cx);
                        })),
                );
            }
            chips
        };
        div()
            .id(("row", i))
            .debug_selector(move || format!("row-{i}"))
            .role(Role::ListItem)
            .aria_label(format!("{}, {lane}, {how}", a.address()))
            .aria_selected(selected)
            .w_full()
            .h(px(row_h))
            .flex_none()
            .overflow_hidden()
            .px(px(11.))
            .py(px((metrics.list_row_padding_y - 1.).max(0.)))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when_some(bg, |d, bg| d.bg(bg).border_color(h(t, "border.subtle")))
            .hover(|d| d.bg(h(t, "bg.row.hover")))
            .child(line1)
            .child(line2)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.model.click_row(i, e.modifiers.platform);
                    this.after_change(window, cx);
                }),
            )
            .into_any_element()
    }

    fn reader(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(e) = self.area_slot(crate::areas::Slot::Reader, cx) {
            return e;
        }
        let m = &self.model;
        let focused = m.focus == Pane::Reader;
        let mut col = div()
            .id("reader")
            .debug_selector(|| "reader".into())
            .role(Role::Document)
            .aria_label("Reader")
            .size_full()
            .flex()
            .flex_col()
            .px(px(t.metrics().reader_padding_x))
            .when(focused, |d| d.border_2().border_color(t.accent_hsla(AccentRole::FocusRing)));
        if let Some(tid) = m.focused_thread() {
            let s = m.shared.borrow();
            let subject = s.mailbox.thread(&tid).map(|t| t.subject.clone()).unwrap_or_default();
            let body = s.mailbox.shown_mail(&m.view, &tid).map(|m| m.snippet.clone()).unwrap_or_default();
            drop(s);
            let size = m.zoom.reader_body(t);
            col = col
                .child(label(t, subject, "text.primary", "font.reader.subject"))
                .child(div().id("reader-body").debug_selector(|| "reader-body".into()).max_w(px(READER_BODY_MAX)).text_size(px(size)).child(body));
        }
        if let Some(c) = &m.compose {
            if c.placement == Placement::Inline {
                col = col.child(self.compose_area(t, cx));
            }
        }
        col.into_any_element()
    }

    fn compose_area(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(e) = self.area_slot(crate::areas::Slot::Compose, cx) {
            return e;
        }
        let Some(c) = &self.model.compose else { return div().into_any_element() };
        let d = &c.draft;
        let mut col = div()
            .id("composer")
            .debug_selector(|| "composer".into())
            .role(Role::Form)
            .aria_label("Compose message")
            .flex()
            .flex_col()
            .gap(px(SPACING[2]))
            .p(px(SPACING[4]))
            .child(div().id("compose-to").role(Role::TextInput).aria_label("To").child(label(t, format!("To: {}", d.recipients.text), "text.primary", "font.ui")))
            .child(div().id("compose-body").role(Role::MultilineTextInput).aria_label("Message body").min_h(px(120.)).child(label(t, d.body.text.clone(), "text.primary", "font.reader.body")));
        if d.autocomplete_open {
            col = col.child(div().id("autocomplete").role(Role::ListBox).aria_label("Suggestions").bg(h(t, "bg.raised")).rounded(px(RADIUS_POPOVER)).child(label(t, "Suggestions", "text.secondary", "font.footer")));
        }
        if let Some(q) = &d.quote {
            col = col.child(
                div()
                    .id("quote")
                    .role(Role::Button)
                    .aria_label(if q.expanded { "Quoted text, expanded" } else { "Quoted text, collapsed" })
                    .child(label(t, if q.expanded { q.text.clone() } else { "•••".into() }, "text.secondary", "font.ui")),
            );
        }
        col.into_any_element()
    }

    fn footer(&self, t: &Theme) -> AnyElement {
        let m = &self.model;
        // The design frame's shortcut bar (D135): keycap + label pairs 18 apart,
        // then the sync status with its dot at the right.
        let mono = t.font("font.mono").family;
        let mut left = div().flex().items_center().gap(px(18.)).min_w_0().overflow_hidden();
        match m.chord_hint(std::time::Instant::now()) {
            Some(c) => left = left.child(label(t, c, "text.secondary", "font.footer")),
            None => {
                for (k, (keys, name)) in m.footer_hint_pairs().into_iter().enumerate() {
                    left = left.child(
                        div()
                            .debug_selector(move || format!("footer-hint-{k}"))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                // The design strokes inside the keycap: pad 1 pt less.
                                div()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(h(t, "bg.row.hover"))
                                    .border_1()
                                    .border_color(h(t, "border.subtle"))
                                    .child(div().font_family(mono).text_size(px(11.)).line_height(px(15.)).text_color(h(t, "text.primary")).child(keys)),
                            )
                            .child(txt(t, name, 12.0, 400.0, h(t, "text.secondary")).probe(format!("footer-hint-label-{k}"))),
                    );
                }
            }
        }
        let hint = m.hint.clone();
        let healthy = m.footer_healthy();
        div()
            .id("footer")
            .debug_selector(|| "footer".into())
            .role(Role::Status)
            .aria_label("Shortcut hints and sync status")
            .h(px(t.metrics().footer_height))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(18.))
            .px(px(20.))
            .bg(h(t, "bg.sidebar"))
            .border_t_1()
            .border_color(h(t, "border.subtle"))
            .child(left)
            .child(div().flex_1())
            .when_some(hint, |d, s| d.child(label(t, s, "warning.text", "font.footer")))
            .child(
                div()
                    .debug_selector(|| "footer-status".into())
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(7.)).rounded_full().bg(h(t, if healthy { "success.text" } else { "warning.text" })))
                    .child(txt(t, m.footer_status(), 12.0, 400.0, h(t, "text.tertiary")).probe("footer-status-text")),
            )
            .into_any_element()
    }

    /// The message-row context menu as the frame Context Menus — Message
    /// Row draws it (D150): a raised rounded panel of 26 pt rows, key hints
    /// in mono at the right, the highlight in the accent fill, hairlines
    /// between groups, Spam and Trash in the danger colour; ▸ items open a
    /// submenu beside their row. A click outside closes it.
    fn row_menu(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.model.row_menu.as_ref()?;
        const W: f32 = 260.;
        const ROW: f32 = 26.;
        const SEP: f32 = 9.;
        let mono = t.font("font.mono").family;
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        // Padding 5 + 5 and a 1 pt border each side.
        let height: f32 = 12. + menu.items.iter().map(|i| if i.is_some() { ROW } else { SEP }).sum::<f32>();
        let x = menu.at.0.min(vw - W - 8.).max(8.);
        let y = menu.at.1.min(vh - height - 8.).max(8.);
        let accent = t.accent_hsla(AccentRole::DefaultButton);
        let panel = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Menu)
                .absolute()
                .w(px(W))
                .p(px(5.))
                .rounded(px(8.))
                .bg(h(t, "bg.raised"))
                .border_1()
                .border_color(h(t, "border.subtle"))
                .shadow_lg()
                .flex()
                .flex_col()
        };
        let row = |id: (&'static str, usize), title: String, hint: Option<String>, chevron: bool, lit: bool, danger: bool| {
            let fg = if lit { h(t, "accent.on") } else if danger { h(t, "critical.text") } else { h(t, "text.primary") };
            let key = format!("{}-{}", id.0, id.1);
            div()
                .id(id)
                .debug_selector(move || key.clone())
                .role(Role::MenuItem)
                .aria_label(title.clone())
                .h(px(ROW))
                .px(px(10.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .when(lit, |d| d.bg(accent))
                .child(div().flex_1().child(txt(t, title, 13.0, 400.0, fg)))
                .when_some(hint, |d, k| d.child(div().font_family(mono.clone()).text_size(px(10.)).text_color(if lit { fg } else { h(t, "text.tertiary") }).child(k)))
                .when(chevron, |d| d.child(crate::icons::icon("chevron-right", 11.0, if lit { fg } else { h(t, "text.tertiary") })))
        };
        let sep = || div().h(px(SEP)).flex().items_center().child(div().h(px(1.)).w_full().bg(h(t, "border.subtle")));
        let mut list = panel("row-menu").aria_label("Message actions").left(px(x)).top(px(y));
        let mut sub_top = None;
        let mut offset = 5.;
        for (i, it) in menu.items.iter().enumerate() {
            let Some(it) = it else {
                list = list.child(sep());
                offset += SEP;
                continue;
            };
            let lit = menu.highlight == Some(i) || menu.submenu == Some(i);
            if menu.submenu == Some(i) {
                sub_top = Some(y + offset - 5.);
            }
            let danger = matches!(it.command.as_deref(), Some("fini.spam" | "fini.trash"));
            list = list.child(
                row(("row-menu-item", i), it.title.clone(), it.hint.clone(), !it.submenu.is_empty(), lit, danger)
                    .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                        if let Some(m) = this.model.row_menu.as_mut() {
                            if *on {
                                m.highlight = Some(i);
                                let has_sub = m.items.get(i).and_then(|x| x.as_ref()).is_some_and(|x| !x.submenu.is_empty());
                                m.submenu = has_sub.then_some(i);
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.model.choose_row_menu(i, None);
                        this.after_change(window, cx);
                    })),
            );
            offset += ROW;
        }
        let mut layer = div()
            .id("row-menu-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.model.row_menu = None;
                    this.after_change(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.model.row_menu = None;
                    this.after_change(window, cx);
                }),
            )
            .child(list);
        if let (Some(si), Some(top)) = (menu.submenu, sub_top) {
            if let Some(Some(parent)) = menu.items.get(si) {
                let sx = if x + 2. * W + 4. <= vw { x + W - 4. } else { x - W + 4. };
                let mut sub = panel("row-submenu").aria_label(parent.title.clone()).left(px(sx)).top(px(top));
                for (k, s) in parent.submenu.iter().enumerate() {
                    sub = sub.child(
                        row(("row-submenu-item", k), s.title.clone(), s.hint.clone(), false, false, false)
                            .hover(|d| d.bg(accent))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.model.choose_row_menu(si, Some(k));
                                this.after_change(window, cx);
                            })),
                    );
                }
                layer = layer.child(sub);
            }
        }
        Some(layer.into_any_element())
    }

    fn overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let o = self.model.overlay.as_ref()?;
        let mono = t.font("font.mono").family;
        // A keycap: mono text on the row-hover fill, stroked (the frames').
        let cap = |keys: String, framed: bool| {
            div()
                .flex_none()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .when(framed, |d| d.bg(h(t, "bg.row.hover")).border_1().border_color(h(t, "border.subtle")))
                .child(div().font_family(mono).text_size(px(10.)).line_height(px(14.)).text_color(h(t, if framed { "text.primary" } else { "text.secondary" })).child(keys))
        };
        let hint = |k: &str, what: &str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().font_family(mono).text_size(px(11.)).text_color(h(t, "text.secondary")).child(k.to_string()))
                .child(div().font_family(mono).text_size(px(11.)).text_color(h(t, "text.tertiary")).child(what.to_string()))
        };
        let (sheet, top) = match o {
            Overlay::Palette(p) => {
                // The command-palette frame (D143): query row with the
                // command glyph, icon + title + group + keycap rows, hints.
                let mut sheet = div()
                    .id("overlay")
                    .debug_selector(|| "palette".into())
                    .role(Role::Dialog)
                    .aria_label("Command palette")
                    .w(px(600.))
                    .rounded(px(RADIUS_POPOVER))
                    .bg(h(t, "bg.raised"))
                    .border_1()
                    .border_color(h(t, "border.subtle"))
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col();
                sheet = sheet.child(
                    div()
                        .id("palette-query")
                        .debug_selector(|| "palette-query".into())
                        .role(Role::SearchInput)
                        .aria_label("Command")
                        .h(px(46.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(16.))
                        .border_b_1()
                        .border_color(h(t, "border.subtle"))
                        .child(crate::icons::icon("command", 15., h(t, "text.secondary")))
                        .child(query_text(t, &p.query).flex_1())
                        // The captured selection (REQ-KEY-09), quiet at the right.
                        .when_some(p.header(), |d, hd| d.child(div().debug_selector(|| "palette-header".into()).child(txt(t, hd, 11.0, 400.0, h(t, "text.tertiary"))))),
                );
                let mut list = div().debug_selector(|| "palette-rows".into()).flex_none().flex().flex_col().p(px(6.));
                for (i, r) in p.results.iter().take(12).enumerate() {
                    let e = &p.entries[r.index];
                    let text = match &e.shortcut {
                        Some(s) => format!("{}  {s}", e.title),
                        None => e.title.clone(),
                    };
                    let (group, glyph) = model::palette_group(&e.kind);
                    let dim = r.dimmed.is_some();
                    let fg = h(t, if dim { "text.tertiary" } else { "text.primary" });
                    list = list.child(
                        div()
                            .id(("palette-row", i))
                            .role(Role::ListBoxOption)
                            .aria_label(text)
                            .aria_selected(i == p.cursor)
                            .h(px(34.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .when(i == p.cursor, |d| d.bg(crate::theme::to_hsla(t.sheet_row_lit())))
                            .child(crate::icons::icon(glyph, 14., h(t, if dim { "text.tertiary" } else { "text.secondary" })))
                            .child(txt(t, e.title.clone(), 13.0, 400.0, fg).flex_1().min_w_0().overflow_hidden().whitespace_nowrap())
                            .child(div().debug_selector(move || format!("palette-group-{i}")).child(txt(t, group, 11.0, 400.0, h(t, "text.tertiary"))))
                            .when_some(e.shortcut.clone(), |d, s| d.child(div().debug_selector(move || format!("palette-keys-{i}")).child(cap(s, false)))),
                    );
                }
                sheet = sheet.child(list).child(
                    div()
                        .debug_selector(|| "palette-hints".into())
                        .h(px(30.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .px(px(14.))
                        .border_t_1()
                        .border_color(h(t, "border.subtle"))
                        .child(hint("↑↓", "navigate"))
                        .child(hint("⏎", "run"))
                        .child(hint("Esc", "close")),
                );
                (sheet, 150.)
            }
            Overlay::Labels(l) => {
                use crate::inbox::labels::On;
                // The palette's sheet, with a check mark on the labels that
                // the conversations have and a dash where only some do (D229).
                let empty = l.query.text.is_empty();
                let mut list = div().debug_selector(|| "label-rows".into()).flex_none().flex().flex_col().p(px(6.));
                for (i, name, on) in l.visible() {
                    let state = match on {
                        On::All => ", on",
                        On::Some => ", on some",
                        On::None => "",
                    };
                    let mark = div().debug_selector(move || format!("label-mark-{i}-{on:?}")).size(px(14.)).flex_none().flex().items_center().justify_center();
                    let mark = match on {
                        On::All => mark.child(crate::icons::icon("check", 14., h(t, "text.primary"))),
                        On::Some => mark.child(div().w(px(8.)).h(px(1.5)).bg(h(t, "text.secondary"))),
                        On::None => mark,
                    };
                    list = list.child(
                        div()
                            .id(("label-row", i))
                            .debug_selector(move || format!("label-row-{i}"))
                            .role(Role::ListBoxOption)
                            .aria_label(format!("{name}{state}"))
                            .aria_selected(i == l.cursor)
                            .h(px(34.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .when(i == l.cursor, |d| d.bg(crate::theme::to_hsla(t.sheet_row_lit())))
                            .child(mark)
                            .child(txt(t, name.to_string(), 13.0, 400.0, h(t, "text.primary")).flex_1().min_w_0().truncate())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                crate::inbox::labels::choose(&mut this.model, Some(i));
                                this.after_change(window, cx);
                            })),
                    );
                }
                if let Some(line) = l.empty_line() {
                    list = list.child(div().debug_selector(|| "label-empty".into()).h(px(34.)).flex().items_center().px(px(10.)).child(txt(t, line, 13.0, 400.0, h(t, "text.tertiary"))));
                }
                let sheet = div()
                    .id("overlay")
                    .debug_selector(|| "label-list".into())
                    .role(Role::Dialog)
                    .aria_label(l.title())
                    .w(px(600.))
                    .rounded(px(RADIUS_POPOVER))
                    .bg(h(t, "bg.raised"))
                    .border_1()
                    .border_color(h(t, "border.subtle"))
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("label-query")
                            .debug_selector(|| "label-query".into())
                            .role(Role::SearchInput)
                            .aria_label(l.title())
                            .h(px(46.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(16.))
                            .border_b_1()
                            .border_color(h(t, "border.subtle"))
                            .child(crate::icons::icon("layers-2", 15., h(t, "text.secondary")))
                            .child(if empty { txt(t, l.title().to_string(), 15.0, 400.0, h(t, "text.tertiary")) } else { query_text(t, &l.query) }.flex_1())
                            .when_some(l.header(), |d, hd| d.child(txt(t, hd, 11.0, 400.0, h(t, "text.tertiary")))),
                    )
                    .child(list)
                    .child(
                        div()
                            .h(px(30.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .px(px(14.))
                            .border_t_1()
                            .border_color(h(t, "border.subtle"))
                            .child(hint("↑↓", "navigate"))
                            .child(hint("⏎", "choose"))
                            .child(hint("Esc", "close")),
                    );
                (sheet, 150.)
            }
            Overlay::Shortcuts(so) => {
                // The keyboard-shortcuts frame (D143): a wide sheet, title and
                // close hint, REQ-KEY-14's sections flowed into four columns.
                let close = if so.filter.text.is_empty() {
                    "? or Esc to close · edit in Settings › Keyboard".to_string()
                } else {
                    format!("filter “{}” · Esc to close", so.filter.text)
                };
                let close = match so.filter.selection() {
                    None => div().child(close),
                    Some(_) => selected_text(t, &so.filter, |s| div().child(s)).child("” · Esc to close"),
                };
                let close = if so.filter.selection().is_some() { div().flex().child("filter “").child(close) } else { close };
                let mut cols = div().id("overlay-columns").flex().items_start().gap(px(28.)).overflow_y_scroll().max_h(px(640.));
                let mut si = 0usize;
                for (ci, col) in model::overlay_columns(self.model.overlay_sections(), 4).into_iter().enumerate() {
                    let mut c = div().debug_selector(move || format!("overlay-column-{ci}")).flex_1().min_w_0().flex().flex_col();
                    for (n, sec) in col.into_iter().enumerate() {
                        let k = si;
                        si += 1;
                        c = c.child(
                            div()
                                .id(("overlay-heading", k))
                                .role(Role::Heading)
                                .aria_label(sec.title.clone())
                                .when(n > 0, |d| d.mt(px(14.)))
                                .pb(px(6.))
                                .child(txt(t, sec.title.to_uppercase(), 11.0, 600.0, h(t, "text.tertiary"))),
                        );
                        // One row per command, its bindings joined as the
                        // frame's "J / K" (every binding still listed).
                        let mut merged: Vec<(String, String, Vec<String>)> = vec![];
                        for r in sec.rows {
                            let keys = r.keys.replace(" then ", " ");
                            match merged.iter_mut().find(|m| m.0 == r.command) {
                                Some(m) if !m.2.contains(&keys) => m.2.push(keys),
                                Some(_) => {}
                                None => merged.push((r.command, r.title, vec![keys])),
                            }
                        }
                        for (_, title, keys) in merged.into_iter().take(40) {
                            let keys = model::join_keys(&keys);
                            let r_title = title;
                            c = c.child(
                                div()
                                    .h(px(29.))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(txt(t, r_title, 13.0, 400.0, h(t, "text.primary")).flex_1().min_w_0().overflow_hidden().whitespace_nowrap())
                                    .child(cap(keys, true)),
                            );
                        }
                    }
                    cols = cols.child(c);
                }
                let sheet = div()
                    .id("overlay")
                    .debug_selector(|| "shortcut-overlay".into())
                    .role(Role::Dialog)
                    .aria_label("Keyboard shortcuts")
                    .w(px(1100.))
                    .max_w(gpui::relative(0.9))
                    .rounded(px(14.))
                    .bg(h(t, "bg.raised"))
                    .border_1()
                    .border_color(h(t, "border.subtle"))
                    .shadow_lg()
                    .px(px(28.))
                    .pt(px(26.))
                    .pb(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(txt(t, "Keyboard shortcuts", 18.0, 600.0, h(t, "text.primary")).flex_1())
                            .child(div().debug_selector(|| "overlay-hint".into()).font_family(mono).text_size(px(11.)).text_color(h(t, "text.tertiary")).child(close)),
                    )
                    .child(cols);
                (sheet, 110.)
            }
        };
        Some(div().absolute().inset_0().bg(t.hsla("bg.overlay.scrim")).flex().justify_center().pt(px(top)).items_start().child(sheet).into_any_element())
    }

    fn dialog(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Not under the quit question: one at a time.
        let d = self.model.dialog.as_ref().filter(|_| !question::draws(&self.model, "quit-sheet"))?;
        let enabled = d.confirm_enabled();
        // What goes for good with the account, said before it does.
        let unsent = match d {
            Dialog::Revoke { account, .. } => crate::compose::engine(&self.model.shared).borrow().unsent_of(account).line(),
            _ => None,
        };
        let signatures = match d {
            Dialog::Revoke { account, .. } => self.model.shared.borrow().settings.signatures_line(account.as_str()),
            _ => None,
        };
        let files = match d {
            Dialog::Revoke { account, .. } => copies::asked(&self.model.shared.borrow(), account.as_str()),
            _ => vec![],
        };
        let mut sheet = div()
            .id("dialog")
            .debug_selector(|| "dialog".into())
            .role(Role::AlertDialog)
            .aria_label(unsent.iter().chain(&signatures).chain(files.iter().map(|f| &f.line)).fold(d.text().map_or(d.title(), |l| format!("{} {l}", d.title())), |t, l| format!("{t} {l}")))
            .w(px(420.))
            .p(px(SPACING[4]))
            .rounded(px(RADIUS_CARD))
            .bg(h(t, "bg.raised"))
            .flex()
            .flex_col()
            .gap(px(SPACING[3]))
            .child(label(t, d.title(), "text.primary", "font.ui"))
            .children(d.text().map(|l| div().debug_selector(|| "dialog-text".into()).child(label(t, l, "text.secondary", "font.ui"))))
            .children(unsent.map(|l| div().debug_selector(|| "dialog-unsent".into()).child(label(t, l, "text.primary", "font.ui"))))
            .children(signatures.map(|l| div().debug_selector(|| "dialog-signatures".into()).child(label(t, l, "text.primary", "font.ui"))))
            .children(files.into_iter().enumerate().map(|(i, f)| {
                let pair = [(copies::KEEP[i], "Keep it", !f.delete), (copies::DELETE[i], "Delete it too", f.delete)];
                let buttons = pair.map(|(id, name, on)| {
                    let button = div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .role(Role::Button)
                        .aria_label(name)
                        .aria_selected(on)
                        .px(px(SPACING[2]))
                        .rounded(px(RADIUS_INPUT))
                        .border_1()
                        .border_color(h(t, "border.subtle"))
                        .when(on, |d| d.bg(t.accent_hsla(AccentRole::Selection)))
                        .child(label(t, name, "text.primary", "font.ui"))
                        .on_click(cx.listener(move |this, _, window, cx| question::press(this, id, window, cx)));
                    question::ringed(t, &self.model, id, button)
                });
                div()
                    .debug_selector(move || format!("dialog-copy-{i}"))
                    .flex()
                    .flex_col()
                    .gap(px(SPACING[1]))
                    .child(label(t, f.line, "text.primary", "font.ui"))
                    .child(div().flex().gap(px(SPACING[1])).children(buttons))
            }));
        if let Some(cb) = d.checkbox() {
            sheet = sheet.child(div().id("dialog-checkbox").role(Role::CheckBox).aria_label(cb.clone()).child(label(t, cb, "text.primary", "font.ui")).on_click(cx.listener(|this, _, _, cx| {
                this.model.dialog_toggle_checkbox();
                cx.notify();
            })));
        }
        if let Dialog::Revoke { typed, .. } = d {
            sheet = sheet.child(div().id("dialog-input").role(Role::TextInput).aria_label("Account address").child(label(t, typed.clone(), "text.primary", "font.ui")));
        }
        let confirm = match d {
            Dialog::Revoke { .. } | Dialog::EmptyTrash { .. } | Dialog::EmptySpam { .. } => "Remove",
            Dialog::ReplyAnyway { .. } | Dialog::SendAnyway { .. } => "Reply Anyway",
            Dialog::DeleteFile { .. } => "Delete",
            Dialog::MarkAllDone { .. } => "OK",
        };
        let destructive = matches!(d, Dialog::DeleteFile { .. } | Dialog::Revoke { .. } | Dialog::EmptyTrash { .. } | Dialog::EmptySpam { .. });
        sheet = sheet.child(
            div()
                .flex()
                .justify_end()
                .gap(px(SPACING[2]))
                .child(question::ringed(
                    t,
                    &self.model,
                    "dialog-cancel",
                    div()
                        .id("dialog-cancel")
                        .debug_selector(|| "dialog-cancel".into())
                        .role(Role::Button)
                        .aria_label("Cancel")
                        .px(px(SPACING[2]))
                        .child(label(t, "Cancel", "text.primary", "font.ui"))
                        .on_click(cx.listener(|this, _, window, cx| question::press(this, "dialog-cancel", window, cx))),
                ))
                .child(question::ringed(
                    t,
                    &self.model,
                    "dialog-confirm",
                    div()
                        .id("dialog-confirm")
                        .debug_selector(|| "dialog-confirm".into())
                        .role(Role::Button)
                        .aria_label(confirm)
                        .when(!enabled, |d| d.aria_description("disabled"))
                        .px(px(SPACING[2]))
                        .rounded(px(RADIUS_INPUT))
                        .bg(if destructive { h(t, "danger.fill") } else { t.accent_hsla(AccentRole::DefaultButton) })
                        .child(label(t, confirm, if destructive { "danger.on" } else { "accent.on" }, "font.ui"))
                        .on_click(cx.listener(|this, _, window, cx| question::press(this, "dialog-confirm", window, cx))),
                )),
        );
        // A click on a button is not one on the row behind it.
        Some(div().absolute().inset_0().occlude().bg(t.hsla("bg.overlay.scrim")).flex().items_center().justify_center().child(sheet).into_any_element())
    }
}

/// The Go command a sidebar view row stands for (11 › Go). Important has
/// none: Inbox and Important are one destination (09, D73).
pub fn sidebar_command(v: &View) -> Option<&'static str> {
    Some(match v {
        View::Inbox => "fini.go_to.inbox",
        View::Other => "fini.go_to.other",
        View::Notifications => "fini.go_to.notifications",
        View::Marketing => "fini.go_to.marketing",
        View::Screener => "fini.go_to.screener",
        View::Starred => "fini.go_to.starred",
        View::Snoozed => "fini.go_to.snoozed",
        View::Muted => "fini.go_to.muted",
        View::AgentDrafts => "fini.go_to.agent_drafts",
        _ => return None,
    })
}

/// What a sidebar row shows while ⌘ is held (D161): the key that reaches
/// it, read from the live keymap, so a rebinding shows at once. `None` for
/// a row with no Go item of its own (Important, a saved search).
pub fn sidebar_hint(shared: &model::Shared, account: Option<&fini_core::AccountId>, view: Option<&View>) -> Option<String> {
    match (account, view) {
        (Some(a), _) => (1..=9u8).find(|n| shared.mailbox.registry.shortcut_account(*n).is_some_and(|e| &e.id == a)).and_then(|n| sidebar_hint_account(&shared.keymap, n)),
        (None, Some(v)) => sidebar_command(v).and_then(|c| shared.keymap.shortcut_label(c)),
        _ => None,
    }
}

/// The key of `fini.account.n` that reaches account shortcut `n` (⌘1 … ⌘9),
/// found as Go › Account finds it (menus::account_items).
fn sidebar_hint_account(keymap: &crate::keymap::Keymap, n: u8) -> Option<String> {
    keymap.bindings_for("fini.account.n").into_iter().find(|b| b.keys.is_modifier_shortcut() && b.keys.first().key == n.to_string()).map(|b| b.keys.display(keymap.platform))
}

/// What a top-bar tab does: filter the list shown by read state (D169), or,
/// in the Screener and the Critical lane, open the view it names.
#[derive(Clone, Debug, PartialEq)]
enum Tab {
    Read(bool),
    View(View),
}
