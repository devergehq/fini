//! Copy on conversations (REQ-MNU-24): subject, sender and Gmail link, a line
//! each, with a blank line between conversations.

use super::model::{Pane, WindowModel};
use crate::state::layout::WindowKind;
use crate::state::mailbox::Row;
use fini_core::account::{Account, ProviderKind};
use fini_core::ids::{MessageId, ThreadId};
use fini_core::mail::Address;

/// The text Copy puts on the clipboard for `threads`, in the order the list
/// shows them. `None` when none of them is a conversation.
pub fn conversations(w: &mut WindowModel, threads: &[ThreadId]) -> Option<String> {
    let rows = w.list();
    // Search results on the server only: Fini holds the row, not the mail.
    let hits = crate::search::view_hits(w);
    let s = w.shared.borrow();
    let mb = &s.mailbox;
    let blocks: Vec<String> = in_list_order(&rows, threads)
        .into_iter()
        .filter_map(|id| {
            let (account, subject, sender) = match (mb.thread(id), hits.get(id)) {
                (Some(t), _) => (&t.account_id, &t.subject, mb.newest_mail_in(id, w.view.there()).map(|m| name_and_address(&m.from)).unwrap_or_default()),
                (None, Some(h)) => (&h.account, &h.subject, one_line(&h.from)),
                (None, None) => return None,
            };
            let subject = Some(one_line(subject)).filter(|s| !s.is_empty()).unwrap_or_else(|| "(no subject)".into());
            let link = mb.account(account).and_then(|a| gmail_link(&a.account, id));
            Some([Some(subject), Some(sender), link].into_iter().flatten().collect::<Vec<_>>().join("\n"))
        })
        .collect();
    (!blocks.is_empty()).then(|| blocks.join("\n\n"))
}

/// `threads` once each, in the order the list shows them, then those the list
/// has changed since and no longer shows.
fn in_list_order<'a>(rows: &'a [Row], threads: &'a [ThreadId]) -> Vec<&'a ThreadId> {
    let mut out: Vec<&ThreadId> = rows.iter().map(|r| &r.thread).filter(|t| threads.contains(t)).collect();
    out.extend(threads.iter().filter(|t| !rows.iter().any(|r| &r.thread == *t)));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|t| seen.insert(*t));
    out
}

/// The Gmail links of `threads`; a conversation in another kind of account has none.
pub fn gmail_links(w: &mut WindowModel, threads: &[ThreadId]) -> Vec<String> {
    let rows = w.list();
    let hits = crate::search::view_hits(w);
    let s = w.shared.borrow();
    let mb = &s.mailbox;
    in_list_order(&rows, threads)
        .into_iter()
        .filter_map(|id| {
            let account = mb.thread(id).map(|t| &t.account_id).or_else(|| hits.get(id).map(|h| &h.account))?;
            gmail_link(&mb.account(account)?.account, id)
        })
        .collect()
}

/// The message a command on `thread` means: the one in focus while the reading
/// pane has the keys, else the newest that is not a draft.
fn message_of(w: &WindowModel, thread: &ThreadId) -> Option<MessageId> {
    in_focus(w, thread).or_else(|| w.shared.borrow().mailbox.newest_mail_in(thread, w.view.there()).map(|m| m.id.clone()))
}

fn in_focus(w: &WindowModel, thread: &ThreadId) -> Option<MessageId> {
    let reading = w.focus == Pane::Reader || w.kind == WindowKind::Thread;
    reading.then(|| crate::reader::focused_in(w, thread)).flatten()
}

/// The sender's address in each of `threads`, each address once.
pub fn senders(w: &mut WindowModel, threads: &[ThreadId]) -> Vec<String> {
    let rows = w.list();
    let hits = crate::search::view_hits(w);
    let mut out: Vec<String> = vec![];
    for id in in_list_order(&rows, threads) {
        let of = in_focus(w, id).or_else(|| w.shared.borrow().mailbox.sender_mail(id, w.view.there()).map(|m| m.id.clone()));
        let known = of.and_then(|m| w.shared.borrow().mailbox.messages.get(&m).map(|m| m.from.email.clone()));
        let email = known.or_else(|| hits.get(id).map(|h| h.from.rsplit_once('<').map_or(h.from.as_str(), |(_, a)| a.trim_end().trim_end_matches('>')).to_string()));
        if let Some(e) = email.map(|e| one_line(&e)).filter(|e| !e.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(e))) {
            out.push(e);
        }
    }
    out
}

/// The Message-ID header of the message in hand, in its angle brackets.
pub fn message_id(w: &WindowModel, thread: &ThreadId) -> Option<String> {
    let known = message_of(w, thread).and_then(|m| w.shared.borrow().mailbox.messages.get(&m).and_then(|m| m.rfc822_id.clone()));
    let id = one_line(&known.or_else(|| crate::reader::message_id_in(w, thread))?);
    let bare = id.trim_matches(['<', '>']);
    (!bare.is_empty()).then(|| format!("<{bare}>"))
}

/// The conversation in Gmail on the web, opened in the account that holds it
/// whichever Google account the browser shows first. Gmail accounts only.
pub fn gmail_link(a: &Account, thread: &ThreadId) -> Option<String> {
    if a.provider != ProviderKind::Gmail {
        return None;
    }
    let mut u = url::Url::parse_with_params("https://mail.google.com/mail/", [("authuser", a.email.as_str())]).ok()?;
    u.set_fragment(Some(&format!("all/{thread}")));
    Some(u.into())
}

fn name_and_address(a: &Address) -> String {
    let email = one_line(&a.email);
    match a.name.as_deref().map(one_line) {
        Some(n) if !n.is_empty() && !n.eq_ignore_ascii_case(&email) => format!("{n} <{email}>"),
        _ => email,
    }
}

/// Mail writes these: a line break in one would read as another part.
fn one_line(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}
