//! Reply, Reply all and Forward on a search result that is not on this Mac:
//! the result is fetched first, then the reply opens (D239).

use super::live;
use crate::compose::composer::Kind;
use crate::compose::whole;
use crate::state::mailbox::View;
use crate::views::main::model::{notice, ReplyWhenHere, WindowModel};

/// Reply on a search result that is not on this Mac: it opens once the result
/// is fetched. False where nothing can fetch it. A conversation that is here
/// and has nothing but a draft says that there is no mail to answer.
pub fn ask_first(w: &mut WindowModel, kind: Kind, arg: Option<&str>) -> bool {
    if w.focused_thread().is_some_and(|t| w.shared.borrow().mailbox.thread(&t).is_some()) {
        notice(&w.shared, whole::NOT_LOADED.into());
        return true;
    }
    let Some(row) = w.focused_row().filter(|_| matches!(w.view, View::Search(_)) && live::installed()) else { return false };
    let cmd = match kind {
        Kind::ReplyAll => "fini.reply_all",
        Kind::Forward => "fini.forward",
        _ => "fini.reply",
    };
    w.reply_when_here = Some(ReplyWhenHere { account: row.account, thread: row.thread, cmd, arg: arg.map(str::to_string), asked: false });
    w.toast = Some(whole::DOWNLOADING.into());
    true
}

/// Open the reply that waits for its search result, once that is here; drop it
/// when the person went on or the result can't be had. Runs beside the
/// search's own look at the selected row. Whether anything changed.
pub fn reply_when_here(w: &mut WindowModel) -> bool {
    let Some(p) = w.reply_when_here.clone() else { return false };
    let selected = w.focused_thread().is_some() && w.focused_row().is_some_and(|r| r.thread == p.thread && r.account == p.account);
    let stays = selected && w.compose.is_none() && w.shared.borrow().mailbox.account(&p.account).is_some();
    let here = w.shared.borrow().mailbox.newest_mail(&p.thread).is_some() || crate::reader::fetched(&w.shared, &p.thread).is_some();
    if stays && !here {
        let coming = || crate::reader::shared().borrow().remote.results.in_flight(&(p.account.clone(), p.thread.clone()));
        if !coming() && !p.asked {
            super::area(w, |s, _| s.looked = None);
            live::open_remote(w);
        }
        if coming() {
            let shown = p.asked && w.toast.is_some();
            w.reply_when_here = Some(ReplyWhenHere { asked: true, ..p });
            if w.toast.is_none() {
                w.toast = Some(whole::DOWNLOADING.into());
            }
            return !shown;
        }
    }
    w.reply_when_here = None;
    if w.toast.as_ref().is_some_and(|t| t.parts().0 == whole::DOWNLOADING) {
        w.toast = None;
    }
    if stays && here {
        w.run_arg(p.cmd, p.arg.as_deref());
    } else if stays {
        notice(&w.shared, whole::NOT_LOADED.into());
    }
    true
}
