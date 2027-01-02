//! The files that were set aside because Fini could not read them, when an account is
//! removed (REQ-SEC-29): its drafts, messages and settings go from these too.
//!
//! Such a file is cut into pieces, one for each draft or message, and a piece belongs to
//! the account that its own `account` field names. Of a piece without one, nobody can say
//! whose it is: the person is asked, and it stays unless they say otherwise. All that
//! stays is byte for byte what it was.

use super::{kept, store};
use crate::settings::model::SetAside;
use crate::settings::Settings;
use crate::views::main::model::{Shared, SharedRef};
use fini_core::ids::AccountId;
use memchr::memmem;
use serde_json::value::RawValue;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// *Delete* in the banner did not work.
pub const NOT_DELETED: &str = "Fini couldn't delete the file. It's still there. Use Show in Finder to delete it yourself.";

/// The files that can have such copies and hold drafts or messages.
const TEXTS: [&str; 3] = ["drafts.json", store::FILE, store::OLD_FILE];

/// How a draft and a message begin. Inside a text these quotes would be escaped.
const ENTRIES: [&[u8]; 2] = [b"{\"composer\":", b"{\"key\":\""];
/// The same for a draft in Gmail that is still to be deleted.
const LOSER: &[u8] = b"{\"account\":\"";

/// A file the person is asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub file: SetAside,
    pub line: String,
    /// *Delete it too*. *Keep it* is the default.
    pub delete: bool,
}

/// What a removal does with the files in which a piece is nobody's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unassigned {
    pub asked: Vec<Asked>,
    /// The account is the only one, and the file names no other: all of it is its own.
    its_own: Vec<SetAside>,
}

impl Unassigned {
    /// Looked up once, when the question before the removal of `account` opens.
    pub fn of(dir: &Path, s: &Settings, account: &str) -> Unassigned {
        // An account can be missing from Settings because its file was damaged, now or
        // before, and one that is on its way out may have a part here too.
        let read = !s.unopened && copies(&dir.join("settings.json")).is_ok_and(|c| c.is_empty());
        let only = read && s.accounts.iter().all(|a| a.id == account) && s.removing.iter().all(|r| r.id == account);
        let mut out = Unassigned::default();
        for copy in TEXTS.iter().flat_map(|f| copies(&dir.join(f)).unwrap_or_default()) {
            let Ok(file) = stamp(&copy) else { continue };
            let bytes = store::read(&copy).ok().flatten();
            if bytes.as_ref().is_some_and(|b| pieces(b).iter().all(|p| p.of.is_some())) {
                continue;
            }
            if only && bytes.is_some_and(|b| accounts(&b).iter().all(|a| *a == account.as_bytes())) {
                out.its_own.push(file);
            } else {
                out.asked.push(Asked { line: question(&copy), file, delete: false });
            }
        }
        out
    }

    /// The files whose unassigned pieces go with the account.
    pub fn to_delete(&self) -> Vec<SetAside> {
        self.asked.iter().filter(|a| a.delete).map(|a| &a.file).chain(&self.its_own).cloned().collect()
    }
}

/// Its name and time, as the mark of a removal keeps them.
fn stamp(copy: &Path) -> io::Result<SetAside> {
    let at = copy.symlink_metadata()?.modified()?.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    Ok(SetAside { name: copy.file_name().unwrap_or_default().to_string_lossy().into_owned(), modified: at.as_nanos() as u64 })
}

/// What the question before the removal says of it.
fn question(copy: &Path) -> String {
    let at = copy.symlink_metadata().and_then(|m| m.modified()).unwrap_or_else(|_| SystemTime::now());
    let day = jiff::Timestamp::try_from(at).unwrap_or_default().to_zoned(jiff::tz::TimeZone::system()).strftime("%-d %B");
    format!("Fini also has a file it couldn't read, from {day}. It may hold drafts or unsent messages of this account or of another one.")
}

/// A file that was set aside at this start, and the line that says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Noticed {
    line: String,
    pub file: PathBuf,
}

impl Noticed {
    /// It is a file of its own by now. Until the next save that works, the damaged one is
    /// the same file, and the text would stay under that name.
    pub fn may_delete(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        let id = |p: &Path| p.symlink_metadata().ok().map(|m| (m.dev(), m.ino()));
        let this = id(&self.file);
        TEXTS.iter().all(|f| id(&self.file.with_file_name(f)) != this)
    }
}

/// The copies there are in `dir`, before one of `files` is read.
pub fn before(dir: &Path) -> Vec<PathBuf> {
    TEXTS.iter().flat_map(|f| copies(&dir.join(f)).unwrap_or_default()).collect()
}

/// `line` was said about what was set aside since. The Outbox's two files have one line:
/// its buttons are for the first of them, and then for the other.
pub fn noticed(shared: &SharedRef, dir: &Path, before: &[PathBuf], line: &str) {
    let new = self::before(dir).into_iter().filter(|c| !before.contains(c));
    shared.borrow_mut().set_aside.extend(new.map(|file| Noticed { line: line.into(), file }));
}

/// The file that the banner's `line` is about.
pub fn of_line(s: &Shared, line: &str) -> Option<Noticed> {
    s.set_aside.iter().find(|n| n.line == line).cloned()
}

/// *Delete*, confirmed. Whether the file is gone.
pub fn delete(shared: &SharedRef, file: &Path) -> bool {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            tracing::warn!(kind = ?e.kind(), "a file set aside could not be deleted");
            return false;
        }
        _ => {}
    }
    shared.borrow_mut().set_aside.retain(|n| n.file != file);
    true
}

/// A removal may have deleted such a file: then its line goes too.
pub fn settle(shared: &SharedRef) {
    let mut s = shared.borrow_mut();
    let (stay, gone): (Vec<Noticed>, Vec<Noticed>) = std::mem::take(&mut s.set_aside).into_iter().partition(|n| n.file.symlink_metadata().is_ok());
    let gone: Vec<Noticed> = gone.into_iter().filter(|g| stay.iter().all(|n| n.line != g.line)).collect();
    s.set_aside = stay;
    if let Some(hub) = crate::integration::hub().filter(|_| !gone.is_empty()) {
        hub.triage.lock().unwrap().banners.retain(|l| !gone.iter().any(|n| n.line == *l));
    }
    s.mailbox.notices.retain(|l| !gone.iter().any(|n| n.line == *l));
}

/// The buttons of each file in the question, which is about the first ones only. Any
/// other stays.
pub const KEEP: [&str; 6] = ["copy-keep-0", "copy-keep-1", "copy-keep-2", "copy-keep-3", "copy-keep-4", "copy-keep-5"];
pub const DELETE: [&str; 6] = ["copy-delete-0", "copy-delete-1", "copy-delete-2", "copy-delete-3", "copy-delete-4", "copy-delete-5"];

/// The question before the removal of `account` opens: every file is kept unless the
/// person says otherwise now.
pub fn look(shared: &SharedRef, account: &str) {
    let mut s = shared.borrow_mut();
    let Some(dir) = s.folder.clone() else { return };
    let u = Unassigned::of(&dir, &s.settings, account);
    s.unassigned.insert(account.into(), u);
}

/// What it asks about.
pub fn asked(s: &Shared, account: &str) -> Vec<Asked> {
    s.unassigned.get(account).map(|u| u.asked.iter().take(KEEP.len()).cloned().collect()).unwrap_or_default()
}

pub fn buttons(s: &Shared, account: &str) -> Vec<&'static str> {
    (0..asked(s, account).len()).flat_map(|i| [KEEP[i], DELETE[i]]).collect()
}

/// One of those buttons was pressed.
pub fn choose(shared: &SharedRef, account: &str, button: &str) {
    let mut s = shared.borrow_mut();
    let Some(u) = s.unassigned.get_mut(account) else { return };
    for (i, a) in u.asked.iter_mut().enumerate().take(KEEP.len()) {
        if button == KEEP[i] || button == DELETE[i] {
            a.delete = button == DELETE[i];
        }
    }
}

/// Take `account` out of every copy in `dir`. In the files of `unassigned`, a piece that is
/// nobody's goes too. Whether nothing of the account is left that could be assigned: if
/// not, the removal is tried again at the next start.
pub fn forget(dir: &Path, account: &AccountId, unassigned: &[SetAside]) -> bool {
    let mut all = true;
    let mut each = |file: &str, without: &dyn Fn(&Path) -> io::Result<()>| {
        let r = copies(&dir.join(file)).map(|c| c.iter().for_each(|c| {
            if let Err(e) = without(c) {
                // The error's kind only: its text may quote the file.
                tracing::warn!(kind = ?e.kind(), file, "account removal: a file set aside could not be written");
                all = false;
            }
        }));
        if let Err(e) = r {
            tracing::warn!(kind = ?e.kind(), "account removal: the files set aside could not be looked up");
            all = false;
        }
    };
    for file in TEXTS {
        each(file, &|c| clean(c, account, unassigned));
    }
    each("settings.json", &|c| match std::fs::read_to_string(c) {
        Ok(text) => match without_settings(&text, account.as_str()) {
            Some(rest) => write_anew(c, rest.as_bytes()),
            None => Ok(()),
        },
        // Not text, or not to be opened: nothing in it can be assigned.
        Err(e) if [io::ErrorKind::InvalidData, io::ErrorKind::PermissionDenied].contains(&e.kind()) => Ok(()),
        Err(e) => Err(e),
    });
    all
}

fn clean(copy: &Path, account: &AccountId, unassigned: &[SetAside]) -> io::Result<()> {
    let too = !unassigned.is_empty() && unassigned.contains(&stamp(copy)?);
    let bytes = match store::read(copy) {
        Ok(Some(b)) => b,
        Ok(None) => return Ok(()),
        // It can't be opened, so the person was asked about all of it.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return if too { std::fs::remove_file(copy) } else { Ok(()) },
        Err(e) => return Err(e),
    };
    let goes = |p: &Piece| match &p.of {
        Some(a) => a == account.as_str(),
        None => too,
    };
    let (gone, stay): (Vec<Piece>, Vec<Piece>) = pieces(&bytes).into_iter().partition(goes);
    if gone.is_empty() {
        return Ok(());
    }
    if stay.is_empty() {
        return std::fs::remove_file(copy);
    }
    write_anew(copy, &without(&bytes, &gone))
}

/// A new file in the place of the copy, with its date: the question names it.
fn write_anew(copy: &Path, bytes: &[u8]) -> io::Result<()> {
    let at = copy.symlink_metadata()?.modified()?;
    let tmp = copy.with_extension("tmp");
    let put = || {
        kept::write_private(&tmp, bytes)?;
        std::fs::File::options().write(true).open(&tmp)?.set_modified(at)?;
        std::fs::rename(&tmp, copy)
    };
    put().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The copies of `file` that are there, by number. One may be missing in between.
fn copies(file: &Path) -> io::Result<Vec<PathBuf>> {
    let (Some(dir), Some(stem)) = (file.parent(), file.file_stem().and_then(|s| s.to_str())) else { return Ok(vec![]) };
    let number = |name: &str| name.strip_prefix(stem)?.strip_prefix(".unreadable-")?.strip_suffix(".json")?.parse::<u32>().ok();
    let mut all = vec![];
    let there = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        r => r?,
    };
    for e in there {
        let e = e?;
        if let Some(n) = e.file_name().to_str().and_then(number).filter(|_| e.file_type().is_ok_and(|t| t.is_file())) {
            all.push((n, e.path()));
        }
    }
    all.sort();
    Ok(all.into_iter().map(|(_, p)| p).collect())
}

/// One draft or message of a file, or what is left of it.
#[derive(Debug)]
struct Piece {
    at: Range<usize>,
    /// The account it names. `None`: nobody can tell.
    of: Option<String>,
}

fn pieces(b: &[u8]) -> Vec<Piece> {
    let mut all = vec![];
    let mut at = drafts_begin(b);
    // Where each kind of entry begins next. Looked up again only once it is behind: a file
    // can have thousands of damaged ones.
    let mut ahead = [0; 3];
    while at < b.len() {
        let rest = &b[at..];
        // What stands between two entries. A crash can leave zeros.
        if b" \t\r\n,[]}\0".contains(&rest[0]) {
            at += 1;
            continue;
        }
        if rest.starts_with(b"\"losers\":") {
            at += b"\"losers\":".len();
            continue;
        }
        let mut whole = serde_json::Deserializer::from_slice(rest).into_iter::<&RawValue>();
        let read = rest[0] == b'{' && matches!(whole.next(), Some(Ok(_)));
        // A damaged one ends where the next one begins.
        let end = if read { at + whole.byte_offset() } else { next_entry(b, at + 1, &mut ahead) };
        let piece = &b[at..end];
        let begun = ENTRIES.iter().map(|e| find_all(piece, e).count()).sum::<usize>();
        // The first line of the Outbox's file has no text.
        let header = piece.starts_with(b"{\"version\":") && begun == 0 && piece.len() < 200;
        if !header {
            let named = accounts(piece);
            // Two that ran into one may be two people's.
            let one = begun <= 1 && named.windows(2).all(|w| w[0] == w[1]) && (read || unbroken(piece));
            let of = named.first().filter(|_| one).map(|a| String::from_utf8_lossy(a).into_owned());
            all.push(Piece { at: at..end, of });
        }
        at = end;
    }
    all
}

/// A damaged piece that only ends too early. Zeros or other bytes in the middle can cover
/// the border to the next one, whose rest would then count as this one's.
fn unbroken(piece: &[u8]) -> bool {
    let end = piece.iter().rposition(|c| !b" \t\r\n,[]}\0".contains(c)).map_or(0, |i| i + 1);
    std::str::from_utf8(&piece[..end]).is_ok_and(|t| !t.bytes().any(|c| c < 0x20))
}

/// Where the list in a file of drafts begins; 0 for any other file.
fn drafts_begin(b: &[u8]) -> usize {
    let Some(rest) = b.strip_prefix(b"{\"version\":") else { return 0 };
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    let list = b",\"drafts\":[";
    if rest[digits..].starts_with(list) { b.len() - rest.len() + digits + list.len() } else { 0 }
}

fn next_entry(b: &[u8], from: usize, ahead: &mut [usize; 3]) -> usize {
    for (at, begin) in ahead.iter_mut().zip([ENTRIES[0], ENTRIES[1], LOSER]) {
        if *at < from {
            *at = find_all(&b[from..], begin).next().map_or(b.len(), |n| from + n);
        }
    }
    ahead.iter().copied().min().unwrap_or(b.len())
}

/// Every account that a field `account` names.
fn accounts(b: &[u8]) -> Vec<&[u8]> {
    let field = b"\"account\":\"";
    find_all(b, field)
        .filter_map(|i| {
            let id = &b[i + field.len()..];
            Some(&id[..id.iter().position(|c| *c == b'"')?])
        })
        .collect()
}

fn find_all<'a>(b: &'a [u8], what: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    memmem::find_iter(b, what)
}

/// The same bytes without these pieces, and without the comma or line end of each.
fn without(b: &[u8], gone: &[Piece]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut from = 0;
    for p in gone {
        out.extend_from_slice(&b[from..p.at.start]);
        from = p.at.end;
        match (b.get(from), out.last()) {
            (Some(b',' | b'\n'), _) => from += 1,
            // It was the last of its list.
            (_, Some(b',')) if b[from..].iter().find(|c| !b" \t\r\n\0".contains(c)).is_none_or(|c| *c == b']') => {
                out.pop();
            }
            _ => {}
        }
    }
    out.extend_from_slice(&b[from..]);
    out
}

/// A damaged `settings.json` without what it has of `account`: each part that can be read
/// and carries its id. `None`: there is none. Fini writes two spaces for each level, one
/// key or element a line (`settings::rescue`).
fn without_settings(text: &str, account: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let indent = |l: &str| l.len() - l.trim_start_matches(' ').len();
    let keyed = format!("{}:", serde_json::Value::from(account));
    let its = |i: usize| -> Option<usize> {
        let (level, line) = (indent(lines[i]), lines[i].trim());
        let key = line.starts_with(&keyed);
        if key && !line.ends_with(['{', '[']) {
            return Some(i);
        }
        if line != "{" && !key {
            return None;
        }
        let end = (i + 1..lines.len()).find(|j| indent(lines[*j]) <= level)?;
        let close = lines[end].trim().trim_end_matches(',');
        if indent(lines[end]) != level || !["}", "]"].contains(&close) {
            return None;
        }
        let block = lines[i..=end].concat();
        let value = block.trim().trim_end_matches(',');
        let value = if key { value[keyed.len()..].trim_start() } else { value };
        let v: serde_json::Value = serde_json::from_str(value).ok()?;
        (key || ["id", "account"].iter().any(|k| v[k] == account)).then_some(end)
    };
    let mut out = String::with_capacity(text.len());
    let (mut i, mut any) = (0, false);
    while i < lines.len() {
        let Some(end) = its(i) else {
            out.push_str(lines[i]);
            i += 1;
            continue;
        };
        any = true;
        i = end + 1;
        // It was the last of its list.
        if lines.get(i).is_some_and(|l| l.trim_start().starts_with(['}', ']'])) && out.ends_with(",\n") {
            out.truncate(out.len() - 2);
            out.push('\n');
        }
    }
    any.then_some(out)
}
