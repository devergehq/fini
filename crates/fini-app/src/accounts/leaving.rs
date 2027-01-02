//! A removal that a quit or a crash cut off is finished at the next start
//! (REQ-SEC-29, D201). Settings has a mark for each account that is on its way
//! out ([`Leaving`]), written before anything of it is deleted and taken away
//! after the last of it is gone. Only a mark starts this: an account that is
//! merely not in Settings may be there because the file was damaged.

use super::{files_left, removal_line, wipe, AccountId, Connector};
use crate::compose::sig_images::is_name;
use crate::integration::engine::Hub;
use crate::integration::runtime::then;
use crate::settings::Settings;
use crate::views::main::model::{notice, SharedRef};
use fini_core::wipe::RevokeOutcome;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The launch comes first.
pub const AFTER: Duration = Duration::from_secs(5);

fn marked(s: &Settings) -> Vec<(AccountId, String)> {
    s.removing.iter().filter(|r| s.account(&r.id).is_none()).map(|r| (AccountId::new(r.id.as_str()), r.address.clone())).collect()
}

/// What the person is told about messages whose end nobody knows.
fn unconfirmed(s: &Settings) -> Option<String> {
    let from: Vec<&str> = s.removing.iter().filter(|r| r.unconfirmed).map(|r| r.address.as_str()).collect();
    (!from.is_empty()).then(|| format!("Fini could not confirm that a message from {} was sent. Check Sent in Gmail.", from.join(" and one from ")))
}

/// At a start, as soon as the Outbox and the kept drafts are read and before
/// anything can go out: the texts of marked accounts go. Returns the accounts
/// whose files could not be written; they keep their mark.
pub fn texts(shared: &SharedRef, dir: &Path) -> Vec<AccountId> {
    let marks = marked(&shared.borrow().settings);
    if marks.is_empty() {
        return vec![];
    }
    let compose = crate::compose::engine(shared);
    // The fact first, then the message: closed in between, or before the
    // person has read the line, Fini still says it at the next start.
    let news = {
        let (mut s, e) = (shared.borrow_mut(), compose.borrow());
        let mut news = false;
        for r in s.settings.removing.iter_mut().filter(|r| !r.unconfirmed && e.was_sending(&AccountId::new(r.id.as_str()))) {
            (r.unconfirmed, news) = (true, true);
        }
        news
    };
    if news {
        if let Err(e) = shared.borrow().settings.save(dir) {
            tracing::warn!(kind = ?e.kind(), "account removal: not finished now, Settings could not be written");
            return marks.into_iter().map(|(id, _)| id).collect();
        }
    }
    let gone = |id: &AccountId| {
        let unassigned = shared.borrow().settings.removing.iter().find(|r| r.id == id.as_str()).map(|r| r.copies.clone()).unwrap_or_default();
        let files = forget_files(dir, id, &unassigned);
        compose.borrow_mut().finish_removal(id).written && files
    };
    let left = marks.into_iter().map(|(id, _)| id).filter(|id| !gone(id)).collect();
    let line = unconfirmed(&shared.borrow().settings);
    if let Some(l) = line {
        notice(shared, l);
    }
    left
}

/// What no other part of Fini has open: the file of windows, and the files that were set
/// aside. Whether nothing of the account is left there.
pub(super) fn forget_files(dir: &Path, account: &AccountId, unassigned: &[crate::settings::model::SetAside]) -> bool {
    let windows = forget_windows(dir, account);
    crate::compose::copies::forget(dir, account, unassigned) && windows
}

/// Its drafts leave the file of windows (D264). Whether nothing of them is left there.
fn forget_windows(dir: &Path, account: &AccountId) -> bool {
    let r = crate::state::session::Session::forget(dir, account);
    if let Err(e) = &r {
        tracing::warn!(kind = ?e.kind(), "account removal: the file of windows could not be written");
    }
    r.is_ok()
}

/// The rest of it, in the background: the Keychain, the store and the cache.
/// Says something only if there is something to say. `left`: from [`texts`];
/// `after`: [`AFTER`], less in tests.
pub fn finish(cx: &gpui::App, shared: &SharedRef, c: &Connector, hub: &Arc<Hub>, left: Vec<AccountId>, after: Duration) {
    let marks = marked(&shared.borrow().settings);
    if marks.is_empty() {
        return;
    }
    let (c, hub, shared) = (c.clone(), hub.clone(), shared.clone());
    then(cx, async move { tokio::time::sleep(after).await }, move |(), cx| {
        // Other accounts' invites whose event is in its calendar.
        for (id, _) in &marks {
            crate::reader::invite::forget(id, &hub.others(id));
        }
        let open = crate::views::settings::editor_pictures(cx, None);
        pictures(&shared, &open);
        then(cx, async move { finish_all(&c, &hub, marks, &left).await }, move |lines, _| lines.into_iter().for_each(|l| notice(&shared, l)));
    });
}

/// Delete the pictures of the signatures that went with an account (D203),
/// but not one that another signature shows. One in `open`, the signature
/// editor, or one that could not be deleted keeps the mark and is looked at
/// again at the next start. Messages carry their pictures with them: no draft
/// and nothing in the Outbox reads these files when it is sent.
pub fn pictures(shared: &SharedRef, open: &[String]) {
    let Some(files) = crate::compose::engine(shared).borrow().signature_images.clone() else { return };
    let (mut deleted, mut failed) = (vec![], vec![]);
    {
        let mut s = shared.borrow_mut();
        let used = crate::settings::accounts::pictures_of(&s.settings.compose.signatures);
        for r in &mut s.settings.removing {
            let before = failed.len();
            r.pictures.retain(|n| {
                // Not a name Fini gives: not Fini's to delete.
                if !is_name(n) || used.contains(n) {
                    return false;
                }
                if open.contains(n) {
                    return true;
                }
                match files.delete(n) {
                    Ok(()) => deleted.push(n.clone()),
                    Err(e) => {
                        tracing::warn!(kind = ?e.kind(), "account removal: a signature's picture could not be deleted");
                        failed.push(r.address.clone());
                        return true;
                    }
                }
                false
            });
            failed.truncate(before + 1);
        }
        crate::compose::sig_fetch::forget(&deleted, s.settings.compose.signatures.iter().map(|r| r.html.as_str()));
    }
    failed.iter().for_each(|a| notice(shared, files_left(a)));
}

/// One account after the other; what the person has to know.
pub async fn finish_all(c: &Connector, hub: &Arc<Hub>, marks: Vec<(AccountId, String)>, left: &[AccountId]) -> Vec<String> {
    let mut lines = vec![];
    let Some(store) = c.wipe.clone() else { return lines };
    for (id, address) in marks {
        // Never connected in this run: sync has nothing to let go of.
        let r = wipe(&store, c, hub, &id, &address).await;
        match &r {
            Ok(rep) if !left.contains(&id) && !rep.texts_left => {
                tracing::info!(account = %id.as_str(), "account removal: finished, it was cut off");
                hub.wiped.lock().unwrap().insert(id);
            }
            Ok(_) => {}
            Err(_) => tracing::warn!(account = %id.as_str(), "account removal: could not be finished; tried again at the next start"),
        }
        let say = match &r {
            Ok(rep) => rep.incomplete() || matches!(rep.revoke, Some(RevokeOutcome::Failed(_))),
            Err(_) => true,
        };
        if say {
            lines.push(removal_line(&address, &r.map(Some)));
        }
    }
    lines
}

/// Take the marks of the accounts of which nothing is left. A picture that
/// waits, a message still on its way, or a line the person has not read, keeps the mark.
pub fn settle(hub: &Hub, shared: &SharedRef) {
    let mut wiped = hub.wiped.lock().unwrap();
    if wiped.is_empty() {
        return;
    }
    let compose = crate::compose::engine(shared);
    let (Ok(e), Ok(mut s)) = (compose.try_borrow(), shared.try_borrow_mut()) else { return };
    s.settings.removing.retain(|r| {
        let id = AccountId::new(r.id.as_str());
        r.unconfirmed || !r.pictures.is_empty() || !wiped.contains(&id) || e.has_sends(&id)
    });
    wiped.retain(|id| s.settings.removing.iter().any(|r| r.id == id.as_str()));
}

/// The person has read `line`.
pub fn read(s: &mut Settings, line: &str) {
    if unconfirmed(s).as_deref() == Some(line) {
        s.removing.iter_mut().for_each(|r| r.unconfirmed = false);
    }
}
