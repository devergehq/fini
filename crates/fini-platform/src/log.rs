//! Logging (REQ-PLT-23): `tracing` to rotated files in `~/Library/Logs/Fini/` (7 files of
//! 10 MB), with message bodies, tokens and email addresses redacted before anything reaches
//! disk.
//!
//! Redaction happens twice: fields whose name marks them sensitive (`body`, `token`, …) are
//! never formatted, and every formatted line is scrubbed of email addresses and Google token
//! shapes (`ya29.…`, `1//…`) whatever field they arrived in.
//!
//! The same events also go, redacted the same way, into an in-memory ring of the last
//! [`ACTIVITY_LINES`] lines ([`activity`]): the Sync Activity window reads it (REQ-WIN-24).
//! One filter feeds both, so what the file gets, the window gets.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;
use tracing_subscriber::fmt::format::{debug_fn, Writer};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

pub const LOG_FILE: &str = "fini.log";
pub const MAX_FILES: usize = 7;
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Fields that are never written, whatever their value.
pub const SENSITIVE_FIELDS: [&str; 9] = [
    "body", "html", "text", "token", "access_token", "refresh_token", "password", "secret", "raw",
];

/// `~/Library/Logs/Fini`, or `logs` in `FINI_SUPPORT_DIR` ([`crate::dirs`]).
pub fn default_dir() -> Option<PathBuf> {
    crate::dirs::current()?.logs
}

fn patterns() -> &'static [(Regex, &'static str)] {
    static P: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    P.get_or_init(|| {
        vec![
            (Regex::new(r"ya29\.[A-Za-z0-9._\-]*").unwrap(), "<token>"),
            (Regex::new(r"1//[A-Za-z0-9._\-]*").unwrap(), "<token>"),
            (Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+").unwrap(), "<email>"),
            // Anything left that could be half an address.
            (Regex::new(r"@").unwrap(), "(at)"),
        ]
    })
}

/// Scrubs one formatted log line.
pub fn redact(line: &str) -> String {
    let mut out = line.to_string();
    for (re, with) in patterns() {
        out = re.replace_all(&out, *with).into_owned();
    }
    out
}

struct Rotation {
    dir: PathBuf,
    max_files: usize,
    max_bytes: u64,
    file: File,
    size: u64,
}

impl Rotation {
    fn path(dir: &Path, i: usize) -> PathBuf {
        if i == 0 {
            dir.join(LOG_FILE)
        } else {
            dir.join(format!("{LOG_FILE}.{i}"))
        }
    }

    fn rotate(&mut self) -> io::Result<()> {
        let _ = std::fs::remove_file(Self::path(&self.dir, self.max_files - 1));
        for i in (0..self.max_files - 1).rev() {
            let from = Self::path(&self.dir, i);
            if from.exists() {
                std::fs::rename(&from, Self::path(&self.dir, i + 1))?;
            }
        }
        self.file = OpenOptions::new().create(true).append(true).open(Self::path(&self.dir, 0))?;
        self.size = 0;
        Ok(())
    }

    fn write_line(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.size > 0 && self.size + bytes.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(bytes)?;
        self.size += bytes.len() as u64;
        Ok(())
    }
}

/// A `MakeWriter` producing redacted, size-rotated log files.
#[derive(Clone)]
pub struct RotatingRedactedWriter {
    inner: Arc<Mutex<Rotation>>,
}

impl RotatingRedactedWriter {
    pub fn new(dir: &Path) -> io::Result<Self> {
        Self::with_limits(dir, MAX_FILES, MAX_FILE_BYTES)
    }

    pub fn with_limits(dir: &Path, max_files: usize, max_bytes: u64) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = Rotation::path(dir, 0);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(RotatingRedactedWriter {
            inner: Arc::new(Mutex::new(Rotation {
                dir: dir.to_path_buf(),
                max_files: max_files.max(1),
                max_bytes,
                file,
                size,
            })),
        })
    }
}

/// Buffers one event and writes it, redacted, when dropped.
pub struct EventWriter {
    inner: Arc<Mutex<Rotation>>,
    buf: Vec<u8>,
}

impl Write for EventWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventWriter {
    fn drop(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let line = redact(&String::from_utf8_lossy(&self.buf));
        if let Ok(mut r) = self.inner.lock() {
            let _ = r.write_line(line.as_bytes());
        }
    }
}

impl<'a> MakeWriter<'a> for RotatingRedactedWriter {
    type Writer = EventWriter;
    fn make_writer(&'a self) -> EventWriter {
        EventWriter { inner: self.inner.clone(), buf: Vec::new() }
    }
}

/// The filter both the file and the activity ring use: `FINI_LOG` when set, else INFO
/// and above for every target, every `fini_*` crate included.
pub fn default_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_env("FINI_LOG").unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
}

/// The subscriber Fini installs: redacting fields, no ANSI colours, rotated files, and
/// the global [`activity`] ring.
pub fn subscriber(writer: RotatingRedactedWriter) -> impl tracing::Subscriber + Send + Sync {
    subscriber_with(writer, activity().clone())
}

/// [`subscriber`] feeding a given ring (tests use their own).
pub fn subscriber_with(writer: RotatingRedactedWriter, ring: ActivityRing) -> impl tracing::Subscriber + Send + Sync {
    let fields = debug_fn(|w: &mut Writer<'_>, field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
        let name = field.name();
        if SENSITIVE_FIELDS.contains(&name) {
            write!(w, "{name}=<redacted> ")
        } else if name == "message" {
            write!(w, "{value:?} ")
        } else {
            write!(w, "{name}={value:?} ")
        }
    });
    let file = tracing_subscriber::fmt::layer().with_ansi(false).with_target(true).fmt_fields(fields).with_writer(writer);
    tracing_subscriber::registry().with(default_filter()).with(file).with(ActivityLayer::new(ring))
}

/// Installs the global subscriber writing to `dir` (normally [`default_dir`]).
pub fn init(dir: &Path) -> io::Result<()> {
    let writer = RotatingRedactedWriter::new(dir)?;
    tracing::subscriber::set_global_default(subscriber(writer))
        .map_err(|e| io::Error::other(e.to_string()))
}

// ---------------- the activity ring (REQ-WIN-24) ----------------

/// Lines the activity ring keeps; older ones are dropped.
pub const ACTIVITY_LINES: usize = 2_000;

/// One log event as the Sync Activity window shows it. `text` is the message and its
/// fields, already redacted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityLine {
    /// Unix ms when the event was recorded.
    pub at_ms: i64,
    pub level: tracing::Level,
    pub target: String,
    pub text: String,
}

impl ActivityLine {
    /// `14:03:21 WARN  fini_sync::engine: sync: cycle failed account=google-1`, in the
    /// local time `tz_min` minutes east of UTC.
    pub fn format(&self, tz_min: i32) -> String {
        let local = self.at_ms.div_euclid(1000) + i64::from(tz_min) * 60;
        let day = local.rem_euclid(86_400);
        format!("{:02}:{:02}:{:02} {:<5} {}: {}", day / 3600, day % 3600 / 60, day % 60, self.level.as_str(), self.target, self.text)
    }
}

#[derive(Debug)]
struct Ring {
    lines: VecDeque<ActivityLine>,
    cap: usize,
    /// Lines ever pushed: a reader compares it to see whether anything arrived.
    pushed: u64,
}

/// A bounded, ordered buffer of [`ActivityLine`]s, shared between the tracing layer that
/// fills it and the window that reads it. Cloning shares the buffer.
#[derive(Clone, Debug)]
pub struct ActivityRing {
    inner: Arc<Mutex<Ring>>,
}

impl ActivityRing {
    pub fn new(cap: usize) -> Self {
        let cap = cap.max(1);
        ActivityRing { inner: Arc::new(Mutex::new(Ring { lines: VecDeque::with_capacity(cap.min(4_096)), cap, pushed: 0 })) }
    }

    /// Appends a line, dropping the oldest once full.
    pub fn push(&self, line: ActivityLine) {
        let mut r = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if r.lines.len() == r.cap {
            r.lines.pop_front();
        }
        r.lines.push_back(line);
        r.pushed += 1;
    }

    /// Every line held, oldest first.
    pub fn lines(&self) -> Vec<ActivityLine> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).lines.iter().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many lines were ever pushed (not capped): changes whenever one arrives.
    pub fn pushed(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pushed
    }
}

/// The process's activity ring, filled by the subscriber [`init`] installs.
pub fn activity() -> &'static ActivityRing {
    static RING: OnceLock<ActivityRing> = OnceLock::new();
    RING.get_or_init(|| ActivityRing::new(ACTIVITY_LINES))
}

/// Formats an event's message and fields the way the file does: sensitive fields never,
/// the message first, then `name=value` pairs.
#[derive(Default)]
struct LineVisitor {
    message: String,
    fields: String,
}

impl LineVisitor {
    fn field(&mut self, name: &str, value: std::fmt::Arguments<'_>) {
        use std::fmt::Write as _;
        if name == "message" {
            let _ = self.message.write_fmt(value);
            return;
        }
        if !self.fields.is_empty() {
            self.fields.push(' ');
        }
        if SENSITIVE_FIELDS.contains(&name) {
            let _ = write!(self.fields, "{name}=<redacted>");
        } else {
            let _ = write!(self.fields, "{name}=");
            let _ = self.fields.write_fmt(value);
        }
    }

    fn text(self) -> String {
        match (self.message.is_empty(), self.fields.is_empty()) {
            (_, true) => self.message,
            (true, false) => self.fields,
            (false, false) => format!("{} {}", self.message, self.fields),
        }
    }
}

impl tracing::field::Visit for LineVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.field(field.name(), format_args!("{value}"));
    }
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.field(field.name(), format_args!("{value:?}"));
    }
}

/// The tracing layer that pushes every event it sees into an [`ActivityRing`].
pub struct ActivityLayer {
    ring: ActivityRing,
}

impl ActivityLayer {
    pub fn new(ring: ActivityRing) -> Self {
        ActivityLayer { ring }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl<S: tracing::Subscriber> Layer<S> for ActivityLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let mut v = LineVisitor::default();
        event.record(&mut v);
        let meta = event.metadata();
        self.ring.push(ActivityLine { at_ms: now_ms(), level: *meta.level(), target: meta.target().to_string(), text: redact(&v.text()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(dir: &Path) -> String {
        let mut s = String::new();
        for e in std::fs::read_dir(dir).unwrap() {
            s.push_str(&std::fs::read_to_string(e.unwrap().path()).unwrap());
        }
        s
    }

    #[test]
    fn plt_23_logs_contain_no_addresses_tokens_or_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let writer = RotatingRedactedWriter::new(dir.path()).unwrap();
        tracing::subscriber::with_default(subscriber(writer), || {
            tracing::info!(account = "patrick@example.com", "synced 12 messages for patrick@example.com");
            tracing::warn!(token = "ya29.a0AfB_secret", "refresh failed");
            tracing::info!("refreshed with ya29.a0AfB_inline and 1//0gLongRefreshToken-x");
            tracing::info!(body = "Dear Patrick, the merger closes Friday", "rendered body");
            tracing::error!(error = ?"SMTP 550 <bob@client.com.au> rejected", "send failed");
        });
        let logs = read_all(dir.path());
        assert!(logs.contains("synced 12 messages"), "events are written: {logs}");
        let leak = Regex::new(r"@|ya29\.|1//").unwrap();
        assert!(!leak.is_match(&logs), "leaked: {logs}");
        assert!(!logs.contains("merger closes"), "body leaked: {logs}");
        assert!(logs.contains("body=<redacted>"));
    }

    #[test]
    fn plt_23_rotation_keeps_seven_files_within_size() {
        let dir = tempfile::tempdir().unwrap();
        let writer = RotatingRedactedWriter::with_limits(dir.path(), MAX_FILES, 2_000).unwrap();
        tracing::subscriber::with_default(subscriber(writer), || {
            for i in 0..2_000 {
                tracing::info!(n = i, "line {i} padding padding padding padding");
            }
        });
        let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap()).collect();
        assert_eq!(files.len(), 7);
        for f in &files {
            assert!(f.metadata().unwrap().len() <= 2_000);
        }
        assert!(dir.path().join("fini.log.6").exists());
        assert!(!dir.path().join("fini.log.7").exists());
        assert_eq!((MAX_FILES, MAX_FILE_BYTES), (7, 10 * 1024 * 1024));
    }

    fn line(n: usize) -> ActivityLine {
        ActivityLine { at_ms: n as i64, level: tracing::Level::INFO, target: "t".into(), text: format!("line {n}") }
    }

    #[test]
    fn win_24_ring_is_bounded_and_drops_the_oldest() {
        let ring = ActivityRing::new(3);
        for n in 0..5 {
            ring.push(line(n));
        }
        let texts: Vec<_> = ring.lines().into_iter().map(|l| l.text).collect();
        assert_eq!(texts, ["line 2", "line 3", "line 4"]);
        assert_eq!(ring.pushed(), 5);
        assert_eq!(ACTIVITY_LINES, 2_000);
        assert_eq!(activity().inner.lock().unwrap().cap, ACTIVITY_LINES);
    }

    #[test]
    fn win_24_ring_keeps_events_in_order_with_level_target_message_and_fields() {
        let dir = tempfile::tempdir().unwrap();
        let ring = ActivityRing::new(100);
        let writer = RotatingRedactedWriter::new(dir.path()).unwrap();
        tracing::subscriber::with_default(subscriber_with(writer, ring.clone()), || {
            tracing::info!(account = "google-1", fetched = 12, "sync: cycle done");
            tracing::warn!(target: "fini_gmail::provider", label = "fini/x", status = 400, "gmail: labels.create refused");
            tracing::debug!("below the filter");
            tracing::error!("no fields");
        });
        let lines = ring.lines();
        assert_eq!(lines.len(), 3, "INFO and above only: {lines:?}");
        assert_eq!(lines[0].level, tracing::Level::INFO);
        assert_eq!(lines[0].target, "fini_platform::log::tests");
        assert_eq!(lines[0].text, "sync: cycle done account=google-1 fetched=12");
        assert_eq!(lines[1].level, tracing::Level::WARN);
        assert_eq!(lines[1].text, "gmail: labels.create refused label=fini/x status=400");
        assert_eq!(lines[2].text, "no fields");
        assert!(lines.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));
        // 02:03:04 UTC is 13:03:04 at UTC+11.
        let l = ActivityLine { at_ms: (2 * 3600 + 3 * 60 + 4) * 1000, ..lines[1].clone() };
        assert_eq!(l.format(660), "13:03:04 WARN  fini_gmail::provider: gmail: labels.create refused label=fini/x status=400");
        // One source of truth: the file has the same events.
        let file = read_all(dir.path());
        assert!(file.contains("sync: cycle done") && file.contains("labels.create refused") && !file.contains("below the filter"));
    }

    #[test]
    fn win_24_ring_lines_are_redacted_like_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let ring = ActivityRing::new(10);
        let writer = RotatingRedactedWriter::new(dir.path()).unwrap();
        tracing::subscriber::with_default(subscriber_with(writer, ring.clone()), || {
            tracing::info!(account = "patrick@example.com", body = "the merger closes Friday", "synced for patrick@example.com with ya29.secret");
        });
        let text = &ring.lines()[0].text;
        assert!(!text.contains('@') && !text.contains("ya29.") && !text.contains("merger"), "{text}");
        assert!(text.contains("body=<redacted>"), "{text}");
    }
}
