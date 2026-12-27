//! Settings › Calendar (12 §7a, REQ-SET-27), as frame settings-calendar draws it.

use super::*;
use crate::reader::invite::{Step, Who};
use crate::views::reader::invite as sheet;
use fini_provider::calendar::Consent;

/// Google's consent asked from this pane: the account, how far it is, and why it failed.
pub struct Asking {
    pub account: String,
    pub step: Step,
    pub why: Option<String>,
}

const FOOTNOTE: &str = "Reminders come from Fini on this Mac while Fini is running, including with the window closed. All-day events never remind. Google Calendar's own reminders on your phone are not changed.";

/// Why the reminders below do not come, when Settings › Notifications is why
/// (D198). It stands beside the heading, so no row moves.
fn silenced_note(s: &Settings) -> Option<String> {
    let on: Vec<_> = s.accounts.iter().filter(|a| crate::calendar::calendar_on(s, &a.id)).collect();
    let off: Vec<_> = on.iter().filter(|a| crate::calendar::silenced(s, &a.id)).collect();
    match off.as_slice() {
        [] if s.notify.enabled => None,
        [one] if on.len() > 1 && s.notify.enabled => Some(format!("Silenced for {} in Notifications", one.name)),
        some if s.notify.enabled && some.len() < on.len() => Some(format!("Silenced for {} accounts in Notifications", some.len())),
        _ => Some("Silenced in Notifications".into()),
    }
}

fn label(t: &Theme, s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(13.)).line_height(px(16.)).font_weight(gpui::FontWeight(400.)).text_color(t.hsla("text.primary")).child(s.into())
}

fn value(t: &Theme, s: impl Into<SharedString>, token: &str) -> gpui::Div {
    div().text_size(px(12.)).line_height(px(15.)).font_weight(gpui::FontWeight(400.)).text_color(t.hsla(token)).whitespace_nowrap().child(s.into())
}

/// `Melbourne (AEDT), from macOS`
fn zone_line(now_ms: i64) -> String {
    let zone = crate::reader::invite::desk().borrow().zone();
    let short = jiff::Timestamp::from_millisecond(now_ms).map(|x| zone.to_offset_info(x).abbreviation().to_string()).unwrap_or_default();
    let name = zone.iana_name().unwrap_or("UTC");
    format!("{} ({short}), from macOS", name.rsplit('/').next().unwrap_or(name).replace('_', " "))
}

impl SettingsView {
    /// A row on its hairline; `h` is the frame's height, line included.
    fn cal_row(&self, t: &Theme, id: String, h: f32, left: AnyElement, right: AnyElement) -> AnyElement {
        let ring = self.kb_control().is_some_and(|k| k.row_id() == id);
        div()
            .debug_selector(move || id.clone())
            .relative()
            .h(px(h))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(t.hsla("border.subtle"))
            .child(div().flex_1().min_w_0().child(left))
            .child(right)
            .when(ring, |d| d.child(div().absolute().inset_0().rounded(px(RADIUS_INPUT)).border_2().border_color(t.accent_hsla(AccentRole::FocusRing)).debug_selector(|| "settings-kb-focus".into())))
            .into_any_element()
    }

    /// The frame's menu beside its button, the chosen option level with it.
    #[allow(clippy::type_complexity)]
    fn cal_menu(&self, t: &Theme, id: &str, options: Vec<(String, bool, bool, Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>)>) -> AnyElement {
        let at = options.iter().position(|o| o.1).unwrap_or(0) as f32;
        let mut list = div()
            .id(SharedString::from(format!("popup-{id}")))
            .role(Role::ListBox)
            .debug_selector({
                let id = format!("popup-{id}");
                move || id.clone()
            })
            .occlude()
            .min_w(px(190.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(t.hsla("bg.row.hover"))
            .border_1()
            .border_color(t.hsla("border.subtle"))
            .shadow_lg()
            .flex()
            .flex_col();
        for (k, (title, on, default, pick)) in options.into_iter().enumerate() {
            let sel = format!("opt-{id}-{k}");
            let ink = if on { t.hsla("accent.on") } else { t.hsla("text.primary") };
            list = list.child(
                div()
                    .id(SharedString::from(sel.clone()))
                    .debug_selector(move || sel.clone())
                    .role(Role::ListBoxOption)
                    .aria_label(title.clone())
                    .h(px(25.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .map(|d| if on { d.bg(t.accent_hsla(AccentRole::DefaultButton)) } else { d.hover(|d| d.bg(t.hsla("border.subtle"))) })
                    .child(div().size(px(12.)).flex_none().when(on, |d| d.child(crate::icons::icon("check", 12., ink))))
                    .child(div().flex_1().whitespace_nowrap().text_size(px(12.)).line_height(px(15.)).text_color(ink).child(title))
                    .when(default, |d| d.child(div().text_size(px(11.)).line_height(px(13.)).text_color(ink.opacity(0.8)).child("default")))
                    .on_click(pick),
            );
        }
        let place = gpui::anchored().position_mode(gpui::AnchoredPositionMode::Local).anchor(gpui::Anchor::TopRight).position(gpui::point(px(-40.), px(-3. - 25. * at))).snap_to_window_with_margin(px(8.));
        div().absolute().top_0().left_0().size_0().child(gpui::deferred(place.child(list)).with_priority(1)).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn cal_box(&self, t: &Theme, id: String, name: &'static str, shown: String, menu: Option<AnyElement>, disabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let sel = id.clone();
        let key = id.trim_start_matches("ctl-").to_string();
        div()
            .relative()
            .child(
                control_box(t, shown.clone())
                    // The frame's 10 pt is from the outside of the hairline.
                    .px(px(9.))
                    .bg(t.hsla("bg.row.hover"))
                    .id(SharedString::from(id))
                    .debug_selector(move || sel.clone())
                    .role(Role::ComboBox)
                    .aria_label(format!("{name}: {shown}"))
                    .child(crate::icons::icon("chevrons-up-down", 11., t.hsla("text.tertiary")))
                    .when(disabled, |d| d.opacity(0.4))
                    .when(!disabled, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.open_popup = if this.open_popup.as_deref() == Some(&key) { None } else { Some(key.clone()) };
                            cx.notify();
                        }))
                    }),
            )
            .children(menu)
            .into_any_element()
    }

    /// A keyed row: a switch, or a pop-up with the frame's menu.
    fn cal_keyed(&self, t: &Theme, c: &'static Control, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let key = c.key.expect("a keyed control");
        let id = c.row_id();
        let text = label(t, c.label).probe(format!("set-label-{key}")).into_any_element();
        if matches!(c.kind, Kind::Toggle) {
            let control = self.control(t, c, s, cx);
            return self.cal_row(t, id, 36., text, control);
        }
        let (now, default) = (s.get(key), Settings::default().get(key));
        let menu = (self.open_popup.as_deref() == Some(key)).then(|| {
            let options = c
                .options()
                .into_iter()
                .map(|(v, title)| {
                    let (on, is_default) = (now.as_ref() == Some(&v), default.as_ref() == Some(&v));
                    let pick: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)> = Box::new(cx.listener(move |this, _, _, cx| {
                        this.open_popup = None;
                        this.set(key, v.clone(), cx)
                    }));
                    (title.to_string(), on, is_default, pick)
                })
                .collect();
            self.cal_menu(t, key, options)
        });
        let shown = c.value_title(s).unwrap_or_default().to_string();
        let control = self.cal_box(t, format!("ctl-{key}"), c.label, shown, menu, false, cx);
        let control = if control_disabled(c) { greyed(control, c.row_id()) } else { control };
        self.cal_row(t, id, 39., text, control)
    }

    fn cal_accounts(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let google: Vec<_> = s.accounts.iter().filter(|a| a.kind == "gmail").collect();
        if google.is_empty() {
            return vec![self.cal_row(t, "set-row-calendar-none".into(), 32., value(t, "No Google accounts", "text.tertiary").into_any_element(), div().into_any_element())];
        }
        google
            .into_iter()
            .map(|a| {
                let on = crate::calendar::calendar_on(s, &a.id);
                let (state, token) = match (on, a.calendar_access) {
                    (true, _) => ("Connected", "success.text"),
                    (false, true) => ("Off", "text.secondary"),
                    (false, false) => ("Asks Google when turned on", "text.secondary"),
                };
                let id = a.id.clone();
                let left = div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(sheet::account_colour(t, a.color)))
                    .child(label(t, format!("{} · primary calendar", a.name)).probe(format!("calendar-label-{}", a.id)));
                let right = div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(value(t, state, token).probe(format!("calendar-state-{}", a.id)))
                    .child(switch(t, format!("calendar-on-{}", a.id), format!("{} calendar", a.name), on, false).on_click(cx.listener(move |this, _, _, cx| this.turn_calendar(id.clone(), !on, cx))));
                self.cal_row(t, format!("calendar-account-{}", a.id), 36., left.into_any_element(), right.into_any_element())
            })
            .collect()
    }

    pub(super) fn calendar_pane(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let head = |name: &'static str| {
            div().h(px(37.)).flex_none().pt(px(18.)).child(div().text_size(px(11.)).line_height(px(13.)).font_weight(gpui::FontWeight(600.)).text_color(t.hsla("text.tertiary")).probe(format!("calendar-head-{}", name.to_lowercase().replace(' ', "-"))).child(name))
        };
        let mut col = div().flex().flex_col();
        for c in schema::controls(Pane::Calendar) {
            match c.label {
                "Accounts" => col = col.child(head("ACCOUNTS")).children(self.cal_accounts(t, s, cx)),
                "Time zone" => {
                    let now = self.shared.borrow().clock_ms();
                    col = col.child(self.cal_row(t, c.row_id(), 32., label(t, c.label).into_any_element(), value(t, zone_line(now), "text.secondary").probe("calendar-zone").into_any_element()))
                }
                "Calendar permission" => {
                    let held: Vec<_> = s.accounts.iter().filter(|a| a.calendar_access).map(|a| (a.id.clone(), a.name.clone())).collect();
                    let menu = (self.open_popup.as_deref() == Some("calendar-remove") && !held.is_empty()).then(|| {
                        let options = held
                            .iter()
                            .cloned()
                            .map(|(id, name)| {
                                let pick: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)> = Box::new(cx.listener(move |this, _, _, cx| this.forget_calendar(&id, cx)));
                                (name, false, false, pick)
                            })
                            .collect();
                        self.cal_menu(t, "calendar-remove", options)
                    });
                    let control = self.cal_box(t, "ctl-calendar-remove".into(), c.label, "Remove for an account…".into(), menu, held.is_empty(), cx);
                    col = col.child(self.cal_row(t, c.row_id(), 39., label(t, c.label).into_any_element(), control));
                }
                _ => {
                    match c.label {
                        "New invite" => col = col.child(head("INVITES")),
                        "Remind me before meetings" => {
                            let note = silenced_note(s).map(|n| {
                                div().text_size(px(11.)).line_height(px(13.)).text_color(t.hsla("text.secondary")).whitespace_nowrap().probe("calendar-silenced").child(n)
                            });
                            col = col.child(head("MEETING REMINDERS").flex().items_start().justify_between().children(note))
                        }
                        _ => {}
                    }
                    col = col.child(self.cal_keyed(t, c, s, cx));
                }
            }
        }
        col.child(div().pt(px(12.)).child(div().text_size(px(12.)).line_height(px(17.)).font_weight(gpui::FontWeight(400.)).text_color(t.hsla("text.tertiary")).probe("calendar-footnote").child(FOOTNOTE)))
            .children(self.account_note.clone().map(|n| div().pt(px(8.)).child(value(t, n, "text.secondary").debug_selector(|| "account-note".into()))))
            // Restore Defaults after the frame's content (REQ-SET-06).
            .child(div().pt(px(20.)).flex().justify_end().child(restore_link(t, cx)))
            .into_any_element()
    }

    /// An account's calendar on or off. On without the permission explains
    /// first, then asks Google (REQ-PRV-31, REQ-SET-27).
    pub fn turn_calendar(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        self.open_popup = None;
        if on && !self.shared.borrow().settings.account(&id).is_some_and(|a| a.calendar_access) {
            self.asking = Some(Asking { account: id, step: Step::Explain, why: None });
            return cx.notify();
        }
        self.edit(cx, move |s| {
            s.calendar.accounts.insert(id, on);
            Ok(())
        });
    }

    /// Fini drops the permission at once: nothing more is read or answered.
    /// Then it signs the account in again for mail alone, so the tokens it
    /// keeps no longer cover the calendar (REQ-PRV-31).
    pub fn forget_calendar(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open_popup = None;
        if let Some(c) = calendar_of(id) {
            c.forget();
        }
        let gone = id.to_string();
        self.edit(cx, move |s| {
            s.calendar.accounts.remove(&gone);
            if let Some(a) = s.account_mut(&gone) {
                a.calendar_access = false;
            }
            Ok(())
        });
        self.account_cmd(crate::integration::engine::Cmd::Reauth(fini_core::AccountId::new(id)), "Calendar permission removed. Finish signing in for mail alone in your browser.", cx);
    }

    pub fn ask_google(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.asking.as_mut() else { return };
        let id = a.account.clone();
        let Some(calendar) = calendar_of(&id) else {
            (a.step, a.why) = (Step::Declined, Some("This account isn't signed in.".into()));
            return cx.notify();
        };
        (a.step, a.why) = (Step::Waiting, None);
        Self::on_io(cx, async move { calendar.request_access().await }, move |v, r, cx| {
            // The permission is kept even when the sheet was closed; only the
            // switch waits for the sheet.
            let open = v.asking.as_ref().is_some_and(|a| a.account == id && a.step == Step::Waiting);
            let why = match r {
                Consent::Granted => {
                    if open {
                        v.asking = None;
                    }
                    return v.edit(cx, move |s| {
                        if let Some(a) = s.account_mut(&id) {
                            a.calendar_access = true;
                        }
                        s.calendar.accounts.insert(id, open);
                        Ok(())
                    });
                }
                Consent::Declined => None,
                Consent::WrongAccount(other) => Some(format!("You signed in as {other}.")),
                Consent::Failed(m) => Some(m),
            };
            if let Some(a) = v.asking.as_mut().filter(|_| open) {
                (a.step, a.why) = (Step::Declined, why);
            }
        });
        cx.notify();
    }

    pub(super) fn consent_sheet(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let asking = self.asking.as_ref()?;
        let who = {
            let sh = self.shared.borrow();
            let a = sh.settings.account(&asking.account)?;
            Who { id: a.account_id(), label: a.name.clone(), address: a.address.clone(), colour: a.color, granted: false }
        };
        let at = self.question().and_then(|q| self.ring.at(&q));
        let b = |id: &'static str| sheet::around(t, at == Some(id), id, sheet::button(t, id).on_click(cx.listener(move |this, _, _, cx| this.press(id, cx))));
        let body = match asking.step {
            Step::Explain => sheet::explain(t, format!("Use {}'s calendar in Fini?", who.label), None, &who, b("consent-not-now"), b("consent-continue")),
            Step::Waiting => sheet::waiting(t, b("consent-cancel")),
            Step::Declined => {
                let why = asking.why.clone().unwrap_or_else(|| "Turn it on again when you're ready.".into());
                sheet::declined(t, format!("The calendar is still off. {why}"), b("consent-open-google"), b("consent-try-again"))
            }
        };
        Some(sheet::over(t, body))
    }
}

fn calendar_of(id: &str) -> Option<std::sync::Arc<dyn fini_provider::calendar::CalendarApi>> {
    crate::integration::hub()?.calendars.lock().unwrap().get(&fini_core::AccountId::new(id.to_string())).cloned()
}
