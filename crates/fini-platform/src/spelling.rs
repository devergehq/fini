//! The spell-check trait behind Edit › Spelling (11 REQ-MNU-20): Check Spelling While Typing
//! underlines each misspelt word with suggestions in its context menu; Check Document Now
//! selects the next one. `NSSpellChecker` on macOS (through [`PlatformServices`]);
//! `ISpellChecker` on Windows when it ships.

use std::ops::Range;
use std::sync::Arc;

use crate::PlatformServices;

/// A misspelt word: its byte range in the text, and suggestions (best first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Misspelling {
    pub range: Range<usize>,
    pub suggestions: Vec<String>,
}

pub trait SpellCheck: Send + Sync {
    /// Every misspelt word in `text`, in order.
    fn check(&self, text: &str) -> Vec<Misspelling>;

    /// The first misspelt word at or after byte `from` (Check Document Now).
    fn next_misspelling(&self, text: &str, from: usize) -> Option<Misspelling> {
        self.check(text).into_iter().find(|m| m.range.start >= from)
    }
}

/// Byte ranges of the alphabetic words in `text` (an apostrophe inside a word is part of it).
pub fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (k, &(i, c)) in chars.iter().enumerate() {
        let inner_apostrophe = (c == '\'' || c == '’')
            && start.is_some()
            && chars.get(k + 1).is_some_and(|(_, n)| n.is_alphabetic());
        if c.is_alphabetic() || inner_apostrophe {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            out.push(s..i);
        }
    }
    if let Some(s) = start {
        out.push(s..text.len());
    }
    out.into_iter()
}

/// The production checker: the platform's spell checker.
pub struct PlatformSpellCheck(pub Arc<dyn PlatformServices>);

impl SpellCheck for PlatformSpellCheck {
    fn check(&self, text: &str) -> Vec<Misspelling> {
        let Ok(ranges) = self.0.check_spelling(text) else { return Vec::new() };
        ranges
            .into_iter()
            .map(|r| {
                let suggestions = self.0.spelling_guesses(&text[r.clone()]).unwrap_or_default();
                Misspelling { range: r, suggestions }
            })
            .collect()
    }
}

/// A word list with a correction table: the fallback where the platform has no checker,
/// and for tests.
pub struct WordList {
    pub corrections: Vec<(String, String)>,
}

impl Default for WordList {
    fn default() -> Self {
        WordList {
            corrections: [("teh", "the"), ("recieve", "receive"), ("adress", "address")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        }
    }
}

impl SpellCheck for WordList {
    fn check(&self, text: &str) -> Vec<Misspelling> {
        words(text)
            .filter_map(|r| {
                let w = &text[r.clone()];
                self.corrections
                    .iter()
                    .find(|(bad, _)| bad.eq_ignore_ascii_case(w))
                    .map(|(_, fix)| Misspelling { range: r, suggestions: vec![fix.clone()] })
            })
            .collect()
    }
}

/// The underline ranges a compose body draws while Check Spelling While Typing is on; none
/// when it is off.
pub fn underlines(checker: &dyn SpellCheck, text: &str, enabled: bool) -> Vec<Misspelling> {
    if enabled {
        checker.check(text)
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakePlatform;

    /// REQ-MNU-20 through fini-platform's trait: "teh" in a compose body is underlined and
    /// its suggestions offer "the"; Check Document Now finds it; nothing when the item is off.
    #[test]
    fn mnu_20_spell_check_trait_underlines_teh_and_suggests_the() {
        let fake = Arc::new(FakePlatform::default());
        let checker = PlatformSpellCheck(fake.clone());
        let text = "Thanks for teh update, it's fine.";
        let u = underlines(&checker, text, true);
        assert_eq!(u.len(), 1);
        assert_eq!(&text[u[0].range.clone()], "teh");
        assert_eq!(u[0].suggestions.first().map(String::as_str), Some("the"));
        assert_eq!(checker.next_misspelling(text, 0).unwrap().range, u[0].range);
        assert!(checker.next_misspelling(text, u[0].range.end).is_none());
        assert!(underlines(&checker, text, false).is_empty());
        assert!(fake.calls().iter().any(|c| c == "check_spelling"));
        assert!(fake.calls().iter().any(|c| c == "spelling_guesses"));
        // The word-list fallback has the same shape.
        let w = WordList::default().check("I will recieve it");
        assert_eq!(w[0].suggestions, vec!["receive".to_string()]);
    }

    #[test]
    fn words_split_on_non_letters_and_keep_inner_apostrophes() {
        let t = "it's teh-end, 'quoted'";
        let ws: Vec<&str> = words(t).map(|r| &t[r]).collect();
        assert_eq!(ws, vec!["it's", "teh", "end", "quoted"]);
    }

    /// REQ-TRI-42's platform half: a posted notification carries account, sender and subject,
    /// and a click reports its id (the thread) to the installed handler.
    #[test]
    fn tri_42_posted_notification_click_reports_its_thread() {
        let fake = FakePlatform::default();
        let clicked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let c = clicked.clone();
        fake.set_notification_click_handler(Arc::new(move |id: &str, _: Option<&str>| c.lock().unwrap().push(id.to_string()))).unwrap();
        let n = crate::UserNotification {
            id: "acct-p/t-42".into(),
            title: "Billing <billing@example.com>".into(),
            subtitle: Some("sam.sample@personal.example".into()),
            body: "Invoice overdue".into(),
            sound: Some(crate::Sound::Default), actions: vec![], note: None };
        fake.post_notification(&n).unwrap();
        assert_eq!(fake.state.lock().unwrap().posted, vec![n]);
        assert!(fake.click_notification("acct-p/t-42"));
        assert_eq!(*clicked.lock().unwrap(), vec!["acct-p/t-42".to_string()]);
        assert!(!fake.click_notification("never-posted"));
    }
}
