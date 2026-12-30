//! The possibly-critical keyword scan (03 "Possibly critical",
//! REQ-TRI-38): the safety net under the deterministic detectors.

use crate::item::MailItem;
use crate::pipeline::{Classification, Stage};
use crate::rule::{ci_regex, RuleError};
use regex::Regex;
use fini_core::MailClass;
use serde::Deserialize;

/// The shipped keyword list file.
pub const SHIPPED_KEYWORDS: &str = include_str!("../data/possibly-critical.toml");

#[derive(Deserialize)]
struct KeywordFile {
    keywords: Vec<String>,
}

/// Where a keyword matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchedIn {
    Subject,
    Body,
    Attachment(String),
    /// Nowhere: the message could not be read, so nothing rules it out (D220).
    NotRead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeywordHit {
    pub keyword: String,
    pub matched_in: MatchedIn,
}

impl KeywordHit {
    /// The mark of a message that could not be read.
    pub fn not_read() -> Self {
        KeywordHit { keyword: String::new(), matched_in: MatchedIn::NotRead }
    }
}

/// A compiled keyword list. Keywords match case-insensitively as whole
/// words; in filenames `_`, `-` and `.` count as word breaks, so
/// `Services_Agreement.pdf` matches `agreement`.
#[derive(Clone, Debug)]
pub struct KeywordList {
    words: Vec<(String, Regex)>,
}

impl KeywordList {
    pub fn shipped() -> Self {
        KeywordList::from_toml(SHIPPED_KEYWORDS).expect("shipped keyword list is valid")
    }

    pub fn from_toml(src: &str) -> Result<Self, RuleError> {
        let f: KeywordFile = toml::from_str(src).map_err(|e| RuleError(e.to_string()))?;
        KeywordList::new(&f.keywords)
    }

    pub fn new<S: AsRef<str>>(words: &[S]) -> Result<Self, RuleError> {
        let words = words
            .iter()
            .map(|w| w.as_ref().trim().to_owned())
            .filter(|w| !w.is_empty())
            .map(|w| {
                let pat = w.split_whitespace().map(regex::escape).collect::<Vec<_>>().join(r"[\s_\-.]+");
                ci_regex(&format!(r"(^|[^\p{{L}}\p{{N}}]|_){pat}($|[^\p{{L}}\p{{N}}]|_)")).map(|re| (w, re))
            })
            .collect::<Result<_, _>>()?;
        Ok(KeywordList { words })
    }

    pub fn keywords(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(|(w, _)| w.as_str())
    }

    /// Every keyword hit in subject, body and attachment filenames.
    pub fn find(&self, it: &MailItem) -> Vec<KeywordHit> {
        let mut out = vec![];
        for (w, re) in &self.words {
            if re.is_match(&it.message.subject) {
                out.push(KeywordHit { keyword: w.clone(), matched_in: MatchedIn::Subject });
            }
            if re.is_match(&it.body_text) {
                out.push(KeywordHit { keyword: w.clone(), matched_in: MatchedIn::Body });
            }
            for a in &it.attachment_names {
                if re.is_match(a) {
                    out.push(KeywordHit { keyword: w.clone(), matched_in: MatchedIn::Attachment(a.clone()) });
                }
            }
        }
        out
    }

    /// The scan with 03's scope: every inbox message that is not Critical,
    /// whatever stage decided it, except a thread the user reclassified by
    /// hand (stage 1). Returns the hits when the message is possibly
    /// critical, `None` when out of scope or nothing matched.
    pub fn scan(&self, it: &MailItem, c: &Classification) -> Option<Vec<KeywordHit>> {
        if c.class == MailClass::Critical || c.stage == Stage::UserOverride || !it.message.in_inbox() {
            return None;
        }
        let hits = self.find(it);
        (!hits.is_empty()).then_some(hits)
    }
}
