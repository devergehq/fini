//! The shipped operator file and autocomplete (REQ-SRC-09).

use serde::Deserialize;
use std::sync::OnceLock;

pub const OPERATORS_TOML: &str = include_str!("operators.toml");

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Operator {
    pub name: String,
    /// `address`, `label`, `account` or `date`: values come from Fini's data.
    #[serde(default)]
    pub kind: Option<String>,
    /// Fixed values (`has:`, `is:`, `in:`).
    #[serde(default)]
    pub values: Vec<String>,
    /// A Fini extension, never sent to a provider as is.
    #[serde(default)]
    pub fini: bool,
}

#[derive(Deserialize)]
struct File {
    operator: Vec<Operator>,
}

pub fn operators() -> &'static [Operator] {
    static OPS: OnceLock<Vec<Operator>> = OnceLock::new();
    OPS.get_or_init(|| toml::from_str::<File>(OPERATORS_TOML).expect("operators.toml").operator)
}

pub fn operator(name: &str) -> Option<&'static Operator> {
    operators().iter().find(|o| o.name == name)
}

/// The data autocomplete draws on beyond the operator file.
#[derive(Clone, Debug, Default)]
pub struct Vocabulary {
    /// Contacts and recent senders, from every account.
    pub addresses: Vec<String>,
    pub labels: Vec<String>,
    /// Account names and addresses.
    pub accounts: Vec<String>,
}

/// One autocomplete suggestion: the text that replaces the current word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub replace_from: usize,
    pub text: String,
}

const DATES: [&str; 3] = ["yesterday", "last week", "march"];

/// Every operator, for a new word at byte `at`.
pub fn every(at: usize) -> Vec<Suggestion> {
    operators().iter().map(|o| Suggestion { replace_from: at, text: format!("{}:", o.name) }).collect()
}

/// Suggestions for the word ending at the end of `text` (the caret).
pub fn suggest(text: &str, vocab: &Vocabulary) -> Vec<Suggestion> {
    let start = text.rfind(|c: char| c.is_whitespace() || c == '(' || c == '{').map(|i| i + 1).unwrap_or(0);
    let word = &text[start..];
    let word = word.strip_prefix('-').unwrap_or(word);
    let start = text.len() - word.len();
    if let Some((op, partial)) = word.split_once(':') {
        let op = op.to_ascii_lowercase();
        let Some(o) = operator(&op) else { return vec![] };
        let pool: Vec<String> = match o.kind.as_deref() {
            Some("address") => vocab.addresses.clone(),
            Some("label") => vocab.labels.clone(),
            Some("account") => vocab.accounts.clone(),
            Some("date") => DATES.iter().map(|s| s.to_string()).collect(),
            _ => o.values.clone(),
        };
        let p = partial.to_lowercase();
        let mut seen = std::collections::BTreeSet::new();
        return pool
            .into_iter()
            .filter(|v| {
                let lv = v.to_lowercase();
                if o.kind.as_deref() == Some("address") || o.kind.as_deref() == Some("label") {
                    lv.contains(&p)
                } else {
                    lv.starts_with(&p)
                }
            })
            .filter(|v| seen.insert(v.to_lowercase()))
            .map(|v| Suggestion { replace_from: start + op.len() + 1, text: v })
            .collect();
    }
    if word.is_empty() {
        return vec![];
    }
    let w = word.to_ascii_lowercase();
    operators()
        .iter()
        .filter(|o| o.name.starts_with(&w))
        .map(|o| Suggestion { replace_from: start, text: format!("{}:", o.name) })
        .collect()
}

/// A warning for a `has:` (or other fixed-value) value the file does not list.
pub fn unsupported_value(op: &str, value: &str) -> Option<String> {
    let o = operator(op)?;
    if o.values.is_empty() || o.values.iter().any(|v| v.eq_ignore_ascii_case(value)) {
        return None;
    }
    if op == "has" && value.eq_ignore_ascii_case("pdf") {
        return Some("Gmail does not support has:pdf; use filename:pdf".into());
    }
    Some(format!("Gmail does not support {op}:{value}"))
}
