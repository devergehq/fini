//! What Fini says when `settings.json` can't be read (decisions.md D257): a line in the
//! banner, with the way to the file.

use super::{Found, Settings};
use crate::attachments::desktop::Desktop;
use crate::views::main::model::Shared;
use std::cell::RefCell;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A part of it could not be read.
pub const PART: &str = "Fini couldn't read all of its settings. The file was set aside, not deleted. Check your accounts and signatures in Settings.";
/// There is a file, and it can't be opened.
pub const CLOSED: &str = "Fini can't open its settings file, so it uses the standard settings and saves no changes. Your accounts and mail are still here.";

/// The file, and the one that was set aside because a part of it could not be read. It
/// stays until the person has read the line, or the file is whole again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Unread {
    file: PathBuf,
    aside: Option<PathBuf>,
}

impl Unread {
    /// The settings were just read from `dir`. A file that is damaged gets its second
    /// name now: the line says so.
    pub fn after_read(dir: &Path, settings: &Settings) -> Unread {
        let file = Settings::path_in(dir);
        let aside = if settings.unopened { None } else { set_aside(&file) };
        Unread { file, aside }
    }

    /// The file is whole again, by another program.
    pub fn repaired(&mut self) {
        if self.aside.take().is_some() {
            one_name(&self.file);
        }
    }

    /// The person has read `line`.
    pub fn read(&mut self, line: &str) {
        if line == PART {
            self.aside = None;
        }
    }
}

/// The line for the banner, and the file it is about.
pub fn notice(s: &Shared) -> Option<(&'static str, PathBuf)> {
    if s.settings.unopened {
        return Some((CLOSED, s.unread_settings.file.clone()));
    }
    s.unread_settings.aside.clone().map(|a| (PART, a))
}

fn id(p: &Path) -> Option<(u64, u64)> {
    p.symlink_metadata().ok().map(|m| (m.dev(), m.ino()))
}

/// The second name of a damaged file. `None`: it is whole or empty, or it could not get
/// one; then the next save says so (D257).
fn set_aside(file: &Path) -> Option<PathBuf> {
    match Settings::keep_damaged(file) {
        Ok(Found::Damaged) => second_names(file).into_iter().next(),
        // Repaired while Fini was closed.
        Ok(Found::Whole) => {
            one_name(file);
            None
        }
        Ok(Found::Nothing) => None,
        Err(e) => {
            tracing::warn!(kind = ?e.kind(), "settings: the damaged file could not be set aside");
            None
        }
    }
}

/// The file is whole. A program that wrote into the damaged one wrote under both names:
/// then the second one goes. A damaged file that was replaced stays where it is.
fn one_name(file: &Path) {
    for second in second_names(file) {
        if let Err(e) = std::fs::remove_file(&second) {
            tracing::warn!(kind = ?e.kind(), "settings: the second name of the repaired file stays");
        }
    }
}

/// The names Fini gave this very file when it set it aside, in order. Another link to it
/// is not Fini's.
fn second_names(file: &Path) -> Vec<PathBuf> {
    let (Some(this), Some(dir)) = (id(file), file.parent().and_then(|d| std::fs::read_dir(d).ok())) else { return vec![] };
    let number = |p: &Path| p.file_name()?.to_str()?.strip_prefix("settings.unreadable-")?.strip_suffix(".json")?.parse::<u32>().ok();
    let mut all: Vec<(u32, PathBuf)> = dir.flatten().filter_map(|e| Some((number(&e.path())?, e.path()))).filter(|(_, p)| id(p) == Some(this)).collect();
    all.sort();
    all.into_iter().map(|(_, p)| p).collect()
}

thread_local! {
    static FINDER: RefCell<Option<Arc<dyn Desktop>>> = const { RefCell::new(None) };
}

/// Where [`show`] shows files, from now on.
pub fn show_in(desktop: Arc<dyn Desktop>) {
    FINDER.with(|f| *f.borrow_mut() = Some(desktop));
}

/// Show `file` in Finder.
pub fn show(file: &Path) {
    if let Some(d) = FINDER.with(|f| f.borrow().clone()) {
        d.reveal(file);
    }
}
