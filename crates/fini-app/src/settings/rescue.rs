//! What can still be read of a damaged `settings.json` (decisions.md D257).
//!
//! Fini writes the file with two spaces for each level, one key or element a line. So a
//! part is found by its indentation and read on its own, and what is broken costs itself
//! only. An element of a list, such as an account, counts whole or not at all: half an
//! account could be another one's half.

use super::Settings;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// All that can be used of `bytes`; nothing of it is the defaults.
pub(super) fn settings(bytes: &[u8]) -> Settings {
    let text = super::text_of(bytes.to_vec());
    let lines: Vec<&str> = text.lines().collect();
    let read = part(&lines, 0).and_then(|v| usable(&mut vec![], v)).unwrap_or_default();
    let mut s: Settings = serde_json::from_value(read).unwrap_or_default();
    s.accounts.retain(|a| !a.id.is_empty() && !a.address.is_empty());
    s.normalised()
}

/// A value in which no object has a key twice: that would be two things run into one.
struct Single(Value);

impl<'de> Deserialize<'de> for Single {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Value;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_str<E>(self, v: &str) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
                let mut all = vec![];
                while let Some(Single(v)) = a.next_element()? {
                    all.push(v);
                }
                Ok(all.into())
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
                let mut all = Map::new();
                while let Some((key, Single(v))) = a.next_entry::<String, Single>()? {
                    if all.insert(key, v).is_some() {
                        return Err(A::Error::custom("a key twice"));
                    }
                }
                Ok(all.into())
            }
        }
        d.deserialize_any(V).map(Single)
    }
}

/// What this text says, if all of it can be read. It may end with a comma.
fn whole(text: &str) -> Option<Value> {
    let text = text.trim();
    serde_json::from_str(text.strip_suffix(',').unwrap_or(text)).ok().map(|Single(v)| v)
}

/// The value in these lines. The first may begin with its key's rest, the last may end
/// with a comma.
fn part(lines: &[&str], level: usize) -> Option<Value> {
    let text = lines.join("\n");
    let text = text.trim();
    if let Some(v) = whole(text) {
        return Some(v);
    }
    let inner = "  ".repeat(level + 1);
    let begins = |l: &str, with: char| l.strip_prefix(&inner).is_some_and(|l| l.starts_with(with));
    let all = |with: char| (1..lines.len()).filter(move |i| begins(lines[*i], with)).collect::<Vec<_>>();
    match if level == 0 { '{' } else { text.chars().next()? } {
        '{' => {
            // From each key to the next one, or to the end of this level.
            let keys = all('"');
            let end = (1..lines.len()).find(|i| !lines[*i].trim().is_empty() && !lines[*i].starts_with(&inner)).unwrap_or(lines.len());
            let mut read = Map::new();
            let mut seen = HashSet::new();
            for (n, a) in keys.iter().enumerate() {
                let b = keys.get(n + 1).copied().unwrap_or(end);
                let Some((key, rest)) = lines[*a].split_once(':').filter(|_| *a < b) else { continue };
                let Ok(key) = serde_json::from_str::<String>(key) else { continue };
                let p: Vec<&str> = std::iter::once(rest).chain(lines[a + 1..b].iter().copied()).collect();
                // Twice: one of them is from another object, and nobody knows which.
                if !seen.insert(key.clone()) {
                    read.remove(&key);
                    continue;
                }
                read.extend(part(&p, level + 1).map(|v| (key, v)));
            }
            Some(read.into())
        }
        '[' => {
            // From each bracket to the first that closes one.
            let ends = all('}');
            let read = all('{').into_iter().filter_map(|a| {
                let b = ends.iter().find(|b| **b > a)?;
                whole(&lines[a..=*b].join("\n"))
            });
            Some(read.collect::<Vec<Value>>().into())
        }
        _ => None,
    }
}

/// `v` at this place in the file without what Settings can't read: whole if it can.
fn usable(at: &mut Vec<String>, v: Value) -> Option<Value> {
    let fits = |v: &Value| {
        let all = at.iter().rev().fold(v.clone(), |v, key| Value::Object(Map::from_iter([(key.clone(), v)])));
        serde_json::from_value::<Settings>(all).is_ok()
    };
    if fits(&v) {
        return Some(v);
    }
    match v {
        Value::Object(o) => {
            let kept = o.into_iter().filter_map(|(key, v)| {
                at.push(key.clone());
                let v = usable(at, v);
                at.pop();
                Some((key, v?))
            });
            Some(Value::Object(kept.collect()))
        }
        Value::Array(a) => Some(a.into_iter().filter(|v| fits(&Value::Array(vec![v.clone()]))).collect::<Vec<_>>().into()),
        _ => None,
    }
}
