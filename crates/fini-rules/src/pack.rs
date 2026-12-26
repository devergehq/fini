//! Critical detector packs (03 stage 4) and notification packs (stage 5):
//! versioned TOML data files, one per service, shipped with the app and
//! editable or extendable by the user (REQ-TRI-10, REQ-AGT-24). Fini ships
//! no class rules of its own beyond these files.
//!
//! A pack file:
//!
//! ```toml
//! service = "GitHub"
//! version = 1
//!
//! [[detector]]                       # stage 4: Critical when authenticated
//! name = "GitHub security alert"
//! sender_domains = ["github.com"]    # DKIM and From must align with one
//! claims = ["GitHub"]                # words a lookalike would use
//! subject = "(?i)security alert"     # subject or body must match (either)
//! body = "..."
//! headers = [{ name = "X-GitHub-Reason", regex = "^security_alert$" }]
//!
//! [[notification]]                   # stage 5
//! name = "GitHub review requested"
//! from_domains = ["github.com"]
//! headers = [{ name = "X-GitHub-Reason", regex = "^(review_requested|assign|mention)$" }]
//! class = "important"
//! ```

use crate::classname;
use crate::item::{domain_within, MailItem};
use crate::rule::{ci_regex, RuleError};
use regex::Regex;
use fini_core::MailClass;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The shipped pack files, embedded so a fresh install can write them out
/// to the user's packs directory. File name → contents.
pub const SHIPPED_PACKS: &[(&str, &str)] = &[
    ("adobe-sign.toml", include_str!("../packs/adobe-sign.toml")),
    ("apple.toml", include_str!("../packs/apple.toml")),
    ("atlassian.toml", include_str!("../packs/atlassian.toml")),
    ("ato.toml", include_str!("../packs/ato.toml")),
    ("aws.toml", include_str!("../packs/aws.toml")),
    ("docusign.toml", include_str!("../packs/docusign.toml")),
    ("fly.toml", include_str!("../packs/fly.toml")),
    ("github.toml", include_str!("../packs/github.toml")),
    ("google.toml", include_str!("../packs/google.toml")),
    ("linear.toml", include_str!("../packs/linear.toml")),
    ("microsoft.toml", include_str!("../packs/microsoft.toml")),
    ("netlify.toml", include_str!("../packs/netlify.toml")),
    ("paypal.toml", include_str!("../packs/paypal.toml")),
    ("slack.toml", include_str!("../packs/slack.toml")),
    ("stripe.toml", include_str!("../packs/stripe.toml")),
    ("vercel.toml", include_str!("../packs/vercel.toml")),
    ("xero.toml", include_str!("../packs/xero.toml")),
];

/// [`PackSet::domains`] of the shipped packs.
pub fn shipped_domains() -> Vec<String> {
    static D: OnceLock<Vec<String>> = OnceLock::new();
    D.get_or_init(|| PackSet::shipped().domains().into_iter().map(str::to_owned).collect()).clone()
}

#[derive(Deserialize, Debug, Clone)]
struct HeaderSpec {
    name: String,
    #[serde(default)]
    regex: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
struct DetectorSpec {
    name: String,
    sender_domains: Vec<String>,
    #[serde(default)]
    claims: Vec<String>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    headers: Vec<HeaderSpec>,
}

#[derive(Deserialize, Debug, Clone)]
struct NotificationSpec {
    name: String,
    from_domains: Vec<String>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    headers: Vec<HeaderSpec>,
    class: String,
}

#[derive(Deserialize, Debug, Clone)]
struct PackFile {
    service: String,
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "detector")]
    detectors: Vec<DetectorSpec>,
    #[serde(default, rename = "notification")]
    notifications: Vec<NotificationSpec>,
}

#[derive(Debug, Clone)]
struct HeaderMatch {
    name: String,
    regex: Option<Regex>,
}

impl HeaderMatch {
    fn compile(h: &HeaderSpec) -> Result<Self, RuleError> {
        Ok(HeaderMatch { name: h.name.clone(), regex: h.regex.as_deref().map(ci_regex).transpose()? })
    }
    fn matches(&self, it: &MailItem) -> bool {
        it.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(&self.name))
            .any(|(_, v)| self.regex.as_ref().is_none_or(|r| r.is_match(v.trim())))
    }
}

/// Subject/body content test: with both given, either may match.
#[derive(Debug, Clone)]
struct Content {
    subject: Option<Regex>,
    body: Option<Regex>,
}

impl Content {
    fn compile(subject: &Option<String>, body: &Option<String>) -> Result<Self, RuleError> {
        Ok(Content { subject: subject.as_deref().map(ci_regex).transpose()?, body: body.as_deref().map(ci_regex).transpose()? })
    }
    fn matches(&self, it: &MailItem) -> bool {
        match (&self.subject, &self.body) {
            (None, None) => true,
            (s, b) => {
                s.as_ref().is_some_and(|r| r.is_match(&it.message.subject)) || b.as_ref().is_some_and(|r| r.is_match(&it.body_text))
            }
        }
    }
}

/// A compiled critical detector.
#[derive(Debug, Clone)]
pub struct Detector {
    pub service: String,
    pub name: String,
    pub sender_domains: Vec<String>,
    claims: Vec<Regex>,
    /// Claim words squashed to lower-case alphanumerics, for the domain check.
    claim_words: Vec<String>,
    content: Content,
    headers: Vec<HeaderMatch>,
}

/// How a detector matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectorHit {
    pub service: String,
    pub name: String,
    /// DKIM passed with a domain aligned to the detector's sender domain,
    /// the From domain is aligned to that same domain, and DMARC did not
    /// fail (REQ-TRI-11, REQ-AGT-24).
    pub authenticated: bool,
}

impl Detector {
    /// The message claims to be from this service: its From domain is one
    /// of the sender domains, or its display name or From domain carries a
    /// claim word (how lookalikes present themselves).
    fn claimed(&self, it: &MailItem) -> bool {
        let dom = it.from_domain();
        if self.sender_domains.iter().any(|d| domain_within(&dom, d)) {
            return true;
        }
        let squashed_dom: String = dom.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        self.claims.iter().any(|re| re.is_match(it.from_display()))
            || self.claim_words.iter().any(|w| w.len() >= 4 && squashed_dom.contains(w.as_str()))
    }

    fn authenticated(&self, it: &MailItem) -> bool {
        if it.auth.dmarc == crate::item::AuthVerdict::Fail {
            return false;
        }
        let from = it.from_domain();
        self.sender_domains.iter().any(|d| domain_within(&from, d) && it.auth.dkim_aligned_with(d))
    }

    pub fn check(&self, it: &MailItem) -> Option<DetectorHit> {
        if !self.claimed(it) || !self.content.matches(it) || !self.headers.iter().all(|h| h.matches(it)) {
            return None;
        }
        Some(DetectorHit { service: self.service.clone(), name: self.name.clone(), authenticated: self.authenticated(it) })
    }
}

/// A compiled notification-pack entry.
#[derive(Debug, Clone)]
pub struct NotificationRule {
    pub service: String,
    pub name: String,
    pub class: MailClass,
    from_domains: Vec<String>,
    content: Content,
    headers: Vec<HeaderMatch>,
}

impl NotificationRule {
    pub fn matches(&self, it: &MailItem) -> bool {
        let dom = it.from_domain();
        self.from_domains.iter().any(|d| domain_within(&dom, d))
            && self.content.matches(it)
            && self.headers.iter().all(|h| h.matches(it))
    }
}

/// Every loaded pack, detectors and notification entries in load order
/// (files sorted by name; entries in file order).
#[derive(Debug, Clone, Default)]
pub struct PackSet {
    pub detectors: Vec<Detector>,
    pub notifications: Vec<NotificationRule>,
    /// `service` → file it came from.
    pub files: Vec<(String, PathBuf)>,
}

impl PackSet {
    /// The shipped packs, from the embedded copies.
    pub fn shipped() -> Self {
        let mut set = PackSet::default();
        for (name, src) in SHIPPED_PACKS {
            set.add_source(Path::new(name), src).unwrap_or_else(|e| panic!("shipped pack {name} is invalid: {e}"));
        }
        set
    }

    /// Load every `*.toml` file in `dir` (the user's editable packs
    /// directory). Packs are data: a new file takes effect on the next load
    /// without rebuilding the app.
    pub fn load_dir(dir: &Path) -> Result<Self, RuleError> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| RuleError(format!("{}: {e}", dir.display())))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        paths.sort();
        let mut set = PackSet::default();
        for p in paths {
            let src = std::fs::read_to_string(&p).map_err(|e| RuleError(format!("{}: {e}", p.display())))?;
            set.add_source(&p, &src)?;
        }
        Ok(set)
    }

    /// Write the shipped packs into `dir`, keeping any file the user
    /// already has (their edits win). Returns the files written.
    pub fn install_shipped(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
        std::fs::create_dir_all(dir)?;
        let mut written = vec![];
        for (name, src) in SHIPPED_PACKS {
            let p = dir.join(name);
            if !p.exists() {
                std::fs::write(&p, src)?;
                written.push(p);
            }
        }
        Ok(written)
    }

    /// Parse and add one pack file's contents.
    pub fn add_source(&mut self, path: &Path, src: &str) -> Result<(), RuleError> {
        let f: PackFile = toml::from_str(src).map_err(|e| RuleError(format!("{}: {e}", path.display())))?;
        let _ = f.version;
        for d in &f.detectors {
            if d.sender_domains.is_empty() {
                return Err(RuleError(format!("{}: detector {} has no sender_domains", path.display(), d.name)));
            }
            self.detectors.push(Detector {
                service: f.service.clone(),
                name: d.name.clone(),
                sender_domains: d.sender_domains.iter().map(|s| s.to_ascii_lowercase()).collect(),
                claims: d.claims.iter().map(|c| ci_regex(&format!(r"\b{}\b", regex::escape(c)))).collect::<Result<_, _>>()?,
                claim_words: d
                    .claims
                    .iter()
                    .map(|c| c.chars().filter(|ch| ch.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase())
                    .collect(),
                content: Content::compile(&d.subject, &d.body)?,
                headers: d.headers.iter().map(HeaderMatch::compile).collect::<Result<_, _>>()?,
            });
        }
        for n in &f.notifications {
            let class = classname::parse(&n.class)
                .ok_or_else(|| RuleError(format!("{}: notification {} has unknown class {}", path.display(), n.name, n.class)))?;
            self.notifications.push(NotificationRule {
                service: f.service.clone(),
                name: n.name.clone(),
                class,
                from_domains: n.from_domains.iter().map(|s| s.to_ascii_lowercase()).collect(),
                content: Content::compile(&n.subject, &n.body)?,
                headers: n.headers.iter().map(HeaderMatch::compile).collect::<Result<_, _>>()?,
            });
        }
        self.files.push((f.service, path.to_path_buf()));
        Ok(())
    }

    /// First detector that matches; an authenticated match is preferred
    /// over an unauthenticated one.
    pub fn detect(&self, it: &MailItem) -> Option<DetectorHit> {
        let mut weak = None;
        for d in &self.detectors {
            if let Some(hit) = d.check(it) {
                if hit.authenticated {
                    return Some(hit);
                }
                weak.get_or_insert(hit);
            }
        }
        weak
    }

    pub fn notification(&self, it: &MailItem) -> Option<&NotificationRule> {
        self.notifications.iter().find(|n| n.matches(it))
    }

    /// Every domain the packs name as a service's own.
    pub fn domains(&self) -> BTreeSet<&str> {
        let d = self.detectors.iter().flat_map(|d| &d.sender_domains);
        d.chain(self.notifications.iter().flat_map(|n| &n.from_domains)).map(String::as_str).collect()
    }

    pub fn services(&self) -> Vec<&str> {
        self.files.iter().map(|(s, _)| s.as_str()).collect()
    }
}
