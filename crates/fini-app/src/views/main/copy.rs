//! Copy on conversations (REQ-MNU-24): subject, sender and Gmail link, a line
//! each, with a blank line between conversations.

use super::model::WindowModel;
use fini_core::account::{Account, ProviderKind};
use fini_core::ids::ThreadId;
use fini_core::mail::Address;

/// The text Copy puts on the clipboard for `threads`, in the order the list
/// shows them. `None` when none of them is a conversation.
pub fn conversations(w: &mut WindowModel, threads: &[ThreadId]) -> Option<String> {
    let rows = w.list();
    // Search results on the server only: Fini holds the row, not the mail.
    let hits = crate::search::view_hits(w);
    let s = w.shared.borrow();
    let mb = &s.mailbox;
    let mut ordered: Vec<&ThreadId> = rows.iter().map(|r| &r.thread).filter(|t| threads.contains(t)).collect();
    // Selected, but the list has changed since and no longer shows it.
    ordered.extend(threads.iter().filter(|t| !rows.iter().any(|r| &r.thread == *t)));
    let mut seen = std::collections::BTreeSet::new();
    let blocks: Vec<String> = ordered
        .into_iter()
        .filter(|t| seen.insert(*t))
        .filter_map(|id| {
            let (account, subject, sender) = match (mb.thread(id), hits.get(id)) {
                (Some(t), _) => (&t.account_id, &t.subject, mb.latest(id).map(|m| name_and_address(&m.from)).unwrap_or_default()),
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
