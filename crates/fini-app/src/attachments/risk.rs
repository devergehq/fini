//! Risk levels (06 "Safety"): the shipped dangerous list (REQ-ATT-34), red
//! chips with a confirmation naming the real type (REQ-ATT-12), archive
//! listings read without extraction (REQ-ATT-14), and the one-level raise for
//! DMARC failures and Screener first-time senders (REQ-ATT-38).

use fini_store::attachments::Risk;
use serde::Deserialize;
use std::io::Cursor;
use std::sync::OnceLock;

pub const RISK_TYPES_TOML: &str = include_str!("risk-types.toml");

#[derive(Deserialize, Debug)]
pub struct RiskTypes {
    pub macos: Vec<String>,
    pub windows: Vec<String>,
    pub webloc_file_url: Vec<String>,
    pub macro_office: Vec<String>,
    pub archives: Vec<String>,
    pub markup: Vec<String>,
}

pub fn types() -> &'static RiskTypes {
    static T: OnceLock<RiskTypes> = OnceLock::new();
    T.get_or_init(|| toml::from_str(RISK_TYPES_TOML).expect("risk-types.toml"))
}

/// A risk level with the reasons shown in the chip tooltip and the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assessment {
    pub level: Risk,
    pub reasons: Vec<String>,
}

impl Assessment {
    fn none() -> Self {
        Assessment { level: Risk::None, reasons: vec![] }
    }
    fn at_least(&mut self, l: Risk, why: impl Into<String>) {
        if rank(l) > rank(self.level) {
            self.level = l;
        }
        self.reasons.push(why.into());
    }
    pub fn tooltip(&self) -> String {
        self.reasons.join("; ")
    }
}

fn rank(r: Risk) -> u8 {
    match r {
        Risk::None => 0,
        Risk::Caution => 1,
        Risk::Dangerous => 2,
    }
}

const BIDI: [char; 9] = ['\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'];

pub fn extension(name: &str) -> Option<String> {
    let clean: String = name.chars().filter(|c| !BIDI.contains(c)).collect();
    let (_, ext) = clean.rsplit_once('.')?;
    Some(ext.trim().to_ascii_lowercase())
}

fn dangerous_ext(ext: &str) -> bool {
    let t = types();
    t.macos.iter().chain(&t.windows).any(|e| e.eq_ignore_ascii_case(ext))
}

/// What a dangerous extension really is, for the confirmation (REQ-ATT-12).
pub fn real_type(name: &str, sniffed: Option<&str>) -> String {
    if let Some(s) = sniffed.and_then(executable_kind) {
        return s.to_string();
    }
    match extension(name).as_deref() {
        Some("app") => "an application".into(),
        Some("pkg" | "mpkg") => "an installer package".into(),
        Some("dmg" | "img" | "iso") => "a disk image".into(),
        Some("command" | "tool" | "sh" | "zsh" | "csh" | "terminal") => "a shell script".into(),
        Some("scpt" | "scptd" | "applescript") => "an AppleScript".into(),
        Some("workflow" | "action") => "an Automator workflow".into(),
        Some("exe" | "com" | "scr" | "pif") => "a Windows program".into(),
        Some("msi" | "msp") => "a Windows installer".into(),
        Some("bat" | "cmd" | "ps1" | "psm1" | "vbs" | "vbe" | "js" | "jse" | "wsf" | "wsh" | "hta") => "a Windows script".into(),
        Some("jar") => "a Java program".into(),
        Some(e) => format!("a .{e} file that can run code"),
        None => "a file that can run code".into(),
    }
}

/// Sniff executables from magic bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xCF, 0xFA, 0xED, 0xFE, ..] | [0xCE, 0xFA, 0xED, 0xFE, ..] | [0xFE, 0xED, 0xFA, 0xCE, ..] | [0xFE, 0xED, 0xFA, 0xCF, ..] | [0xCA, 0xFE, 0xBA, 0xBE, ..] => {
            Some("application/x-mach-binary")
        }
        [b'M', b'Z', ..] => Some("application/vnd.microsoft.portable-executable"),
        [0x7F, b'E', b'L', b'F', ..] => Some("application/x-elf"),
        [b'#', b'!', ..] => Some("text/x-shellscript"),
        [b'%', b'P', b'D', b'F', ..] => Some("application/pdf"),
        [b'P', b'K', 3, 4, ..] => Some("application/zip"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, ..] => Some("application/x-7z-compressed"),
        _ => None,
    }
}

fn executable_kind(sniffed: &str) -> Option<&'static str> {
    match sniffed {
        "application/x-mach-binary" => Some("a Mac program (Mach-O)"),
        "application/vnd.microsoft.portable-executable" => Some("a Windows program (PE)"),
        "application/x-elf" => Some("a Linux program (ELF)"),
        "text/x-shellscript" => Some("a shell script"),
        _ => None,
    }
}

/// Classify one attachment from its name, declared type, and (once
/// downloaded) its bytes.
pub fn assess(name: &str, declared_type: &str, bytes: Option<&[u8]>) -> Assessment {
    let mut a = Assessment::none();
    let t = types();
    if name.chars().any(|c| BIDI.contains(&c)) {
        a.at_least(Risk::Dangerous, "file name contains a right-to-left override");
    }
    let ext = extension(name).unwrap_or_default();
    let parts: Vec<String> = name.to_ascii_lowercase().split('.').skip(1).map(str::to_string).collect();
    if dangerous_ext(&ext) {
        if parts.len() >= 2 {
            a.at_least(Risk::Dangerous, format!("double extension: really {}", real_type(name, None)));
        } else {
            a.at_least(Risk::Dangerous, format!("{} ({})", real_type(name, None), format_args!(".{ext}")));
        }
    }
    if t.webloc_file_url.contains(&ext) {
        if let Some(b) = bytes {
            if String::from_utf8_lossy(b).contains("file:") {
                a.at_least(Risk::Dangerous, "web location pointing to a local file");
            }
        }
    }
    if t.macro_office.contains(&ext) {
        a.at_least(Risk::Caution, "Office file with macros");
    }
    if t.markup.contains(&ext) || declared_type.eq_ignore_ascii_case("text/html") || declared_type.eq_ignore_ascii_case("image/svg+xml") {
        a.at_least(Risk::Caution, "HTML or SVG: previewed by Fini with remote content blocked");
    }
    if let Some(b) = bytes {
        let sniffed = sniff(b);
        if let Some(k) = sniffed.and_then(executable_kind) {
            a.at_least(Risk::Dangerous, format!("content is {k}"));
        }
        if t.archives.contains(&ext) {
            match list_archive(&ext, b) {
                Listing::Names(names) => {
                    for n in names {
                        let leaf = n.rsplit(['/', '\\']).next().unwrap_or(&n).to_string();
                        if extension(&leaf).is_some_and(|e| dangerous_ext(&e)) {
                            a.at_least(Risk::Caution, format!("contains {leaf}"));
                        }
                    }
                }
                Listing::Unreadable => a.at_least(Risk::Caution, "encrypted archive: contents cannot be checked"),
                Listing::NotChecked => {}
            }
        }
        if let Some(s) = sniffed {
            if sniffed_mismatch(&ext, declared_type, s) {
                a.at_least(Risk::Caution, format!("content is {s}, not what its name says"));
            }
        }
    }
    a
}

fn sniffed_mismatch(ext: &str, declared: &str, sniffed: &str) -> bool {
    let expected: &[&str] = match ext {
        "pdf" => &["application/pdf"],
        "png" => &["image/png"],
        "jpg" | "jpeg" => &["image/jpeg"],
        "zip" | "docx" | "xlsx" | "pptx" | "docm" | "xlsm" | "pptm" | "jar" => &["application/zip"],
        "7z" => &["application/x-7z-compressed"],
        _ => return executable_kind(sniffed).is_none() && declared.eq_ignore_ascii_case("application/pdf") && sniffed != "application/pdf",
    };
    !expected.contains(&sniffed)
}

pub enum Listing {
    Names(Vec<String>),
    Unreadable,
    NotChecked,
}

/// The archive's file names, read from its directory in memory. Nothing is
/// unpacked, on disk or otherwise.
pub fn list_archive(ext: &str, bytes: &[u8]) -> Listing {
    match ext {
        "zip" => match zip::ZipArchive::new(Cursor::new(bytes)) {
            Ok(mut z) => {
                let mut names = vec![];
                for i in 0..z.len() {
                    match z.by_index_raw(i) {
                        Ok(f) => {
                            if f.encrypted() {
                                return Listing::Unreadable;
                            }
                            names.push(f.name().to_string());
                        }
                        Err(_) => return Listing::Unreadable,
                    }
                }
                Listing::Names(names)
            }
            Err(_) => Listing::Unreadable,
        },
        // 7z with encrypted headers, rar and the rest: no reader shipped, so
        // their listing cannot be checked.
        "7z" | "rar" => Listing::Unreadable,
        _ => Listing::NotChecked,
    }
}

/// The risk of a file by itself: its name and type, or what was found in it
/// when it was read.
pub fn of_record(r: &fini_store::attachments::AttachmentRecord) -> Assessment {
    let mut base = assess(&r.filename, &r.declared_type, None);
    if rank(r.risk) > rank(base.level) {
        base.level = r.risk;
    }
    base
}

/// REQ-ATT-38: raise one level for a DMARC failure or a Screener first-time
/// sender, never lower. A DMARC failure is permanent for that message; the
/// Screener raise ends when the sender is accepted (the caller stops passing it).
pub fn raised(base: &Assessment, dmarc_failed: bool, in_screener: bool) -> Assessment {
    let mut a = base.clone();
    let why = if dmarc_failed {
        "raised: sender failed DMARC"
    } else if in_screener {
        "raised: first-time sender in Screener"
    } else {
        return a;
    };
    a.level = match a.level {
        Risk::None => Risk::Caution,
        _ => Risk::Dangerous,
    };
    a.reasons.push(why.into());
    a
}
