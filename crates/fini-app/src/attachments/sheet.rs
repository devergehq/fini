//! The sheet that shows an HTML or SVG attachment in Fini (REQ-ATT-36): its
//! state. The file is drawn by [`super::drawing`], off the main thread;
//! `crate::views::attachments::sheet` puts it on screen.

use super::drawing::{Drawing, Stop};
use crate::views::reader::strips::{NEAR, STRIP_ROWS};
use fini_core::ids::ThreadId;
use fini_store::attachments::AttachmentRecord;
use gpui::{RenderImage, ScrollHandle};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// Said once opening has taken [`SLOW`].
pub const OPENING: &str = "Opening…";
pub const SLOW: std::time::Duration = std::time::Duration::from_millis(500);
pub const BLOCKED: &str = "Remote content is blocked";
pub const CUT: &str = "Only the first part is shown.";
pub const BLOCKED_AND_CUT: &str = "Remote content is blocked. Only the first part is shown.";
pub const NO_LINKS: &str = "Links don't open in a preview";
pub const CANNOT: &str = "This file can't be shown.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Waiting for its first width.
    New,
    Opening,
    Shown,
    Failed,
}

/// What ends the drawing process, for the thread that starts it and the
/// sheet that closes: whichever comes second ends it.
#[derive(Default)]
pub struct Ending {
    closed: bool,
    stop: Option<Stop>,
}

pub type SharedEnding = Arc<Mutex<Ending>>;

/// The process has started.
pub fn started(e: &SharedEnding, stop: Stop) {
    let closed = {
        let mut e = e.lock().unwrap();
        e.stop = Some(stop.clone());
        e.closed
    };
    if closed {
        stop.now();
    }
}

pub struct Sheet {
    pub record: AttachmentRecord,
    pub thread: ThreadId,
    pub bytes: Arc<Vec<u8>>,
    /// The program that draws.
    pub program: PathBuf,
    pub stage: Stage,
    /// It has been opening for [`SLOW`].
    pub slow: bool,
    pub drawing: Option<Arc<Mutex<Drawing>>>,
    pub ending: SharedEnding,
    /// The picture's size in device px, and how many of them make a pt.
    pub cols: u32,
    pub rows: u32,
    pub scale: f32,
    pub blocked: bool,
    pub cut: bool,
    /// A link was clicked.
    pub link: bool,
    /// The strips on screen and near it; `None` while one is being painted.
    pub strips: BTreeMap<u32, Option<Arc<RenderImage>>>,
    pub scroll: ScrollHandle,
}

pub type SharedSheet = Rc<RefCell<Sheet>>;

impl Sheet {
    pub fn new(record: AttachmentRecord, thread: ThreadId, bytes: Vec<u8>, program: PathBuf) -> Sheet {
        Sheet {
            record,
            thread,
            bytes: Arc::new(bytes),
            program,
            stage: Stage::New,
            slow: false,
            drawing: None,
            ending: SharedEnding::default(),
            cols: 0,
            rows: 0,
            scale: 1.0,
            blocked: false,
            cut: false,
            link: false,
            strips: BTreeMap::new(),
            scroll: ScrollHandle::new(),
        }
    }

    /// The sheet's one line under the title.
    pub fn line(&self) -> Option<&'static str> {
        if self.stage == Stage::Opening {
            return self.slow.then_some(OPENING);
        }
        match (self.link, self.blocked, self.cut) {
            (true, ..) => Some(NO_LINKS),
            (_, true, true) => Some(BLOCKED_AND_CUT),
            (_, true, _) => Some(BLOCKED),
            (_, _, true) => Some(CUT),
            _ => None,
        }
    }

    /// The strips to paint for `on_screen`, now marked as asked for, and the
    /// pictures no longer near it.
    pub fn want(&mut self, on_screen: Range<u32>) -> (Vec<u32>, Vec<Arc<RenderImage>>) {
        let last = self.rows.div_ceil(STRIP_ROWS);
        let near = on_screen.start.saturating_sub(NEAR)..on_screen.end.saturating_add(NEAR).min(last);
        let far: Vec<u32> = self.strips.keys().copied().filter(|n| !near.contains(n)).collect();
        let gone = far.iter().filter_map(|n| self.strips.remove(n).flatten()).collect();
        let new: Vec<u32> = on_screen.filter(|n| *n < last && !self.strips.contains_key(n)).collect();
        for n in &new {
            self.strips.insert(*n, None);
        }
        (new, gone)
    }

    pub fn page(&self, down: bool) {
        let page = self.scroll.bounds().size.height * 0.9;
        let mut o = self.scroll.offset();
        o.y = (if down { o.y - page } else { o.y + page }).clamp(-self.scroll.max_offset().y, gpui::px(0.));
        self.scroll.set_offset(o);
    }
}

/// Closing the sheet drops the work: the process ends, whatever it is doing.
impl Drop for Sheet {
    fn drop(&mut self) {
        let stop = {
            let mut e = self.ending.lock().unwrap();
            e.closed = true;
            e.stop.take()
        };
        if let Some(s) = stop {
            s.now();
        }
    }
}
