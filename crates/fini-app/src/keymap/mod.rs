//! The keymap (09, KEY). 09 owns every binding (D29); this module parses its
//! marked tables at build time and implements contexts with fallback, the
//! text-context rule, presets, the user `keymap.json`, and the checks that
//! `keymap-check.py` runs, so the running app enforces what the spec checks.

pub mod chord;
pub mod keystroke;
pub mod user;

use crate::spec::{self, marked_table, unquote};
pub use keystroke::{KeySeq, Platform, Stroke};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

/// The three Send commands; never bindable without `Cmd`/`Ctrl` (REQ-KEY-19).
pub const SEND_COMMANDS: [&str; 3] = ["fini.send", "fini.send_and_done", "fini.send_later"];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Preset {
    #[default]
    Fini,
    Superhuman,
}

/// 09's context tree.
#[derive(Debug)]
pub struct Contexts {
    parent: HashMap<String, Option<String>>,
    text: BTreeSet<String>,
    order: Vec<String>,
}

impl Contexts {
    pub fn get() -> &'static Contexts {
        static C: OnceLock<Contexts> = OnceLock::new();
        C.get_or_init(|| {
            let t = marked_table(spec::SPEC_09, "contexts");
            let mut parent = HashMap::new();
            let mut text = BTreeSet::new();
            let mut order = Vec::new();
            for r in &t.rows {
                let name = unquote(&r[0]);
                let p = unquote(&r[1]);
                parent.insert(name.clone(), if p == "—" || p.is_empty() { None } else { Some(p) });
                if r[2].trim() == "yes" {
                    text.insert(name.clone());
                }
                order.push(name);
            }
            Contexts { parent, text, order }
        })
    }

    pub fn exists(&self, ctx: &str) -> bool {
        self.parent.contains_key(ctx)
    }

    pub fn names(&self) -> &[String] {
        &self.order
    }

    /// `ctx`, its parent, … up to `Global`.
    pub fn chain(&self, ctx: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = Some(ctx.to_string());
        while let Some(c) = cur {
            cur = self.parent.get(&c).cloned().flatten();
            out.push(c);
        }
        out
    }

    pub fn is_text(&self, ctx: &str) -> bool {
        self.text.contains(ctx)
    }

    /// True if `ctx` or any ancestor is a text context.
    pub fn in_text(&self, ctx: &str) -> bool {
        self.chain(ctx).iter().any(|c| self.is_text(c))
    }
}

/// One row of 09's binding table, as parsed.
#[derive(Clone, Debug)]
pub struct TableRow {
    pub context: String,
    pub command: String,
    pub action: String,
    pub mac: Option<String>,
    pub win: Option<String>,
    pub mechanical: bool,
}

pub fn table_rows() -> &'static [TableRow] {
    static R: OnceLock<Vec<TableRow>> = OnceLock::new();
    R.get_or_init(|| {
        marked_table(spec::SPEC_09, "keymap")
            .rows
            .iter()
            .map(|r| {
                let key = |c: &str| {
                    let u = unquote(c);
                    if u == "—" { None } else { Some(u) }
                };
                TableRow {
                    context: r[0].trim().to_string(),
                    command: unquote(&r[1]),
                    action: r[2].trim().to_string(),
                    mac: key(&r[3]),
                    win: key(&r[4]),
                    mechanical: r[5].trim() == "=",
                }
            })
            .collect()
    })
}

fn preset_rows() -> &'static [(String, String, Option<String>, Option<String>)] {
    static P: OnceLock<Vec<(String, String, Option<String>, Option<String>)>> = OnceLock::new();
    P.get_or_init(|| {
        marked_table(spec::SPEC_09, "presets")
            .rows
            .iter()
            .map(|r| {
                let cmd = |c: &str| {
                    let u = unquote(c);
                    if u.starts_with('(') { None } else { Some(u) }
                };
                (r[0].trim().to_string(), KeySeq::parse(&unquote(&r[1])).expect("preset key").norm(), cmd(&r[2]), cmd(&r[3]))
            })
            .collect()
    })
}

/// A resolved binding.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Binding {
    pub context: String,
    pub keys: KeySeq,
    pub command: String,
    /// Position in 09's table (user bindings sort after every default).
    pub order: usize,
}

/// The outcome of resolving keys typed in a context.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Resolution {
    /// Run this command (found in `context`).
    Command { command: String, context: String },
    /// The keys so far are a chord prefix; wait for more.
    Pending,
    /// No binding; a text field may take the key.
    Unbound,
}

/// A complete keymap for one platform: defaults, preset and user entries merged.
#[derive(Clone, Debug)]
pub struct Keymap {
    pub platform: Platform,
    pub preset: Preset,
    map: BTreeMap<(String, String), Binding>,
}

impl Keymap {
    /// The default keymap for a platform and preset (REQ-KEY-02, REQ-KEY-20).
    pub fn defaults(platform: Platform, preset: Preset) -> Keymap {
        let mut map = BTreeMap::new();
        for (i, row) in table_rows().iter().enumerate() {
            let src = match platform {
                Platform::Mac => &row.mac,
                Platform::Windows => &row.win,
            };
            let Some(src) = src else { continue };
            for ks in keystroke::expand_range(src) {
                let keys = KeySeq::parse(&ks).unwrap_or_else(|e| panic!("09 row {}: {e}", row.command));
                map.entry((row.context.clone(), keys.norm())).or_insert(Binding {
                    context: row.context.clone(),
                    keys,
                    command: row.command.clone(),
                    order: i,
                });
            }
        }
        for (ctx, key, fini, superhuman) in preset_rows() {
            let cmd = match preset {
                Preset::Fini => fini,
                Preset::Superhuman => superhuman,
            };
            map.remove(&(ctx.clone(), key.clone()));
            if let Some(cmd) = cmd {
                let order = table_rows().iter().position(|r| &r.command == cmd).unwrap_or(usize::MAX / 2);
                map.insert(
                    (ctx.clone(), key.clone()),
                    Binding { context: ctx.clone(), keys: KeySeq::parse(key).expect("preset"), command: cmd.clone(), order },
                );
            }
        }
        Keymap { platform, preset, map }
    }

    pub fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.map.values()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, context: &str, keys: &str) -> Option<&str> {
        self.map.get(&(context.to_string(), keys.to_string())).map(|b| b.command.as_str())
    }

    pub fn bind(&mut self, context: &str, keys: KeySeq, command: &str) {
        let order = usize::MAX / 2 + self.map.len();
        self.map.insert(
            (context.to_string(), keys.norm()),
            Binding { context: context.to_string(), keys, command: command.to_string(), order },
        );
    }

    pub fn unbind(&mut self, context: &str, keys: &KeySeq) {
        self.map.remove(&(context.to_string(), keys.norm()));
    }

    /// Resolve keys typed with focus in `ctx` (09 Model: fallback up the tree,
    /// and unmodified character keys never resolve inside a text context).
    pub fn resolve(&self, ctx: &str, keys: &[Stroke]) -> Resolution {
        let contexts = Contexts::get();
        let blocked = contexts.in_text(ctx) && keys.first().is_some_and(Stroke::is_printable_unmodified);
        if blocked {
            return Resolution::Unbound;
        }
        let norm = keys.iter().map(Stroke::norm).collect::<Vec<_>>().join(" ");
        let chain = contexts.chain(ctx);
        // The first context (innermost) with an exact binding wins.
        for c in &chain {
            if let Some(b) = self.map.get(&(c.clone(), norm.clone())) {
                return Resolution::Command { command: b.command.clone(), context: c.clone() };
            }
        }
        let is_prefix = self
            .map
            .values()
            .any(|b| b.keys.0.len() > keys.len() && b.keys.starts_with(keys) && chain.contains(&b.context));
        if is_prefix { Resolution::Pending } else { Resolution::Unbound }
    }

    /// Chord continuations available after `prefix` in `ctx` (footer hint, REQ-KEY-07).
    pub fn continuations(&self, ctx: &str, prefix: &[Stroke]) -> Vec<(Stroke, String)> {
        let chain = Contexts::get().chain(ctx);
        let mut out: Vec<(usize, Stroke, String)> = self
            .map
            .values()
            .filter(|b| chain.contains(&b.context) && b.keys.0.len() == prefix.len() + 1 && b.keys.starts_with(prefix))
            .map(|b| (b.order, b.keys.0[prefix.len()].clone(), b.command.clone()))
            .collect();
        out.sort();
        out.into_iter().map(|(_, s, c)| (s, c)).collect()
    }

    /// Every binding of a command, in 09's table order then user order.
    pub fn bindings_for(&self, command: &str) -> Vec<&Binding> {
        let mut v: Vec<&Binding> = self.map.values().filter(|b| b.command == command).collect();
        v.sort_by_key(|b| (b.order, b.keys.norm()));
        v
    }

    /// The modifier shortcut 11 shows for a command: the first in table order.
    pub fn modifier_shortcut(&self, command: &str) -> Option<KeySeq> {
        self.bindings_for(command).into_iter().find(|b| b.keys.is_modifier_shortcut()).map(|b| b.keys.clone())
    }

    /// The single key or chord 11 draws as a hint (never a key equivalent).
    pub fn key_hint(&self, command: &str) -> Option<KeySeq> {
        self.bindings_for(command).into_iter().find(|b| !b.keys.is_modifier_shortcut()).map(|b| b.keys.clone())
    }

    /// What a UI surface shows: the modifier shortcut, else the key hint.
    pub fn shortcut_label(&self, command: &str) -> Option<String> {
        self.modifier_shortcut(command).or_else(|| self.key_hint(command)).map(|k| k.display(self.platform))
    }

    /// The fixture shape `keymap-check.py --fixture` prints for one platform.
    pub fn fixture(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for b in self.map.values() {
            out.entry(b.context.clone()).or_default().insert(b.keys.norm(), b.command.clone());
        }
        out
    }
}

/// Every command id: 09's binding table plus its registry of unbound commands.
pub fn known_commands() -> &'static BTreeSet<String> {
    static K: OnceLock<BTreeSet<String>> = OnceLock::new();
    K.get_or_init(|| {
        let mut s: BTreeSet<String> = table_rows().iter().map(|r| r.command.clone()).collect();
        for r in marked_table(spec::SPEC_09, "registry").rows {
            s.insert(unquote(&r[0]));
        }
        s
    })
}

/// Shared handle used by views: the active keymap can be swapped atomically.
pub type SharedKeymap = Arc<Keymap>;

/// Results of the structural checks 09's script runs, computed on a keymap.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub collisions: Vec<String>,
    pub undeclared_shadows: Vec<String>,
    pub chord_conflicts: Vec<String>,
    pub text_leaks: Vec<String>,
    pub reserved_hits: Vec<String>,
    pub kept_violations: Vec<String>,
}

fn declared_shadows(platform: Platform) -> BTreeSet<(String, String)> {
    marked_table(spec::SPEC_09, "shadows")
        .rows
        .iter()
        .filter(|r| {
            let p = r[2].trim();
            p == "both" || (p == "macOS" && platform == Platform::Mac) || (p == "Windows" && platform == Platform::Windows)
        })
        .map(|r| (r[0].trim().to_string(), KeySeq::parse(&unquote(&r[1])).expect("shadow key").norm()))
        .collect()
}

/// Collisions in the raw table: the same `(context, keys)` given two commands.
pub fn table_collisions(platform: Platform) -> Vec<String> {
    let mut seen: HashMap<(String, String), String> = HashMap::new();
    let mut out = Vec::new();
    for row in table_rows() {
        let src = match platform {
            Platform::Mac => &row.mac,
            Platform::Windows => &row.win,
        };
        let Some(src) = src else { continue };
        for ks in keystroke::expand_range(src) {
            let k = KeySeq::parse(&ks).expect("key").norm();
            if let Some(prev) = seen.insert((row.context.clone(), k.clone()), row.command.clone()) {
                if prev != row.command {
                    out.push(format!("{} {k}: {prev} vs {}", row.context, row.command));
                }
            }
        }
    }
    out
}

fn reserved(platform: Platform) -> Vec<String> {
    let name = match platform {
        Platform::Mac => "reserved-mac",
        Platform::Windows => "reserved-win",
    };
    marked_table(spec::SPEC_09, name).rows.iter().map(|r| unquote(&r[0])).collect()
}

/// Is a single stroke reserved on this platform (09's reserved lists)?
pub fn reserved_hit(platform: Platform, s: &Stroke) -> Option<String> {
    for pat in reserved(platform) {
        if let Some(mods) = pat.strip_suffix("-*") {
            if mods.split('-').any(|m| m == "win") {
                continue;
            }
            let Ok(need) = Stroke::parse(&format!("{mods}-x")) else { continue };
            if (!need.ctrl || s.ctrl) && (!need.alt || s.alt) && (!need.shift || s.shift) && (!need.cmd || s.cmd) {
                return Some(pat);
            }
            continue;
        }
        if pat == "alt-[a-z]" {
            if s.alt && !s.ctrl && !s.cmd && !s.shift && s.key.len() == 1 && s.key.chars().all(|c| c.is_ascii_lowercase()) {
                return Some(pat);
            }
            continue;
        }
        for e in keystroke::expand_range(&pat) {
            if Stroke::parse(&e).is_ok_and(|r| r.norm() == s.norm()) {
                return Some(pat.clone());
            }
        }
    }
    None
}

impl Keymap {
    /// The checks of 09's verification script, run on this keymap.
    pub fn check(&self) -> CheckReport {
        let contexts = Contexts::get();
        let mut r = CheckReport { collisions: table_collisions(self.platform), ..Default::default() };
        let shadows = declared_shadows(self.platform);
        for b in self.map.values() {
            let k = b.keys.norm();
            // shadows: an ancestor binds the same keys
            for anc in contexts.chain(&b.context).into_iter().skip(1) {
                if let Some(pb) = self.map.get(&(anc.clone(), k.clone())) {
                    if pb.command != b.command && !shadows.contains(&(b.context.clone(), k.clone())) {
                        r.undeclared_shadows.push(format!("{} {k} shadows {anc}", b.context));
                    }
                    break;
                }
            }
            if let Some(p) = reserved_hit(self.platform, b.keys.first()) {
                r.reserved_hits.push(format!("{} {k} hits {p}", b.context));
            }
        }
        for ctx in contexts.names() {
            let chain = contexts.chain(ctx);
            let reach: Vec<&Binding> = self.map.values().filter(|b| chain.contains(&b.context)).collect();
            for b in &reach {
                if !b.keys.is_chord() && reach.iter().any(|o| o.keys.is_chord() && o.keys.0[0] == b.keys.0[0]) {
                    r.chord_conflicts.push(format!("{ctx} {}", b.keys.norm()));
                }
                if contexts.is_text(ctx) && b.keys.first().is_printable_unmodified() {
                    r.text_leaks.push(format!("{ctx} reaches {} {}", b.context, b.keys.norm()));
                }
            }
        }
        // kept shortcuts resolve only to their allowed commands
        let kept = match self.platform {
            Platform::Mac => "kept-mac",
            Platform::Windows => "kept-win",
        };
        for row in marked_table(spec::SPEC_09, kept).rows {
            let key = KeySeq::parse(&unquote(&row[0])).expect("kept key");
            let allowed: BTreeSet<String> = spec::code_spans(&row[2]).into_iter().collect();
            for ctx in contexts.names() {
                if let Resolution::Command { command, .. } = self.resolve(ctx, &key.0) {
                    if !allowed.contains(&command) {
                        r.kept_violations.push(format!("{ctx} {} -> {command}", key.norm()));
                    }
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_chain_walks_to_global() {
        assert_eq!(Contexts::get().chain("Screener"), vec!["Screener", "List", "Mail", "Global"]);
        assert!(Contexts::get().in_text("Autocomplete"));
    }

    #[test]
    fn counts_match_check_summary() {
        // 09's check-summary: bindings mac/fini=228, win/fini=215.
        assert_eq!(Keymap::defaults(Platform::Mac, Preset::Fini).len(), 228);
        assert_eq!(Keymap::defaults(Platform::Windows, Preset::Fini).len(), 215);
    }
}

/// Warnings Settings › Keyboard shows while recording `keys` for `command`
/// in `context` (REQ-KEY-21): same-context conflicts, parent shadows, chord
/// prefixes and reserved shortcuts on either platform.
pub fn recording_warnings(keymap: &Keymap, context: &str, keys: &KeySeq, command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let shown = keys.display(keymap.platform);
    let norm = keys.norm();
    for ctx in Contexts::get().chain(context) {
        if let Some(other) = keymap.get(&ctx, &norm) {
            if other != command {
                let verb = if ctx == context { "is" } else { "shadows" };
                let title = crate::commands::title(other);
                let title = title.split(" / ").next().unwrap_or(&title).to_string();
                if verb == "is" {
                    out.push(format!("{shown} is {title} in {ctx}"));
                } else {
                    out.push(format!("{shown} shadows {title} in {ctx}"));
                }
            }
        }
        let starts_chord = keymap.bindings().any(|b| b.context == ctx && b.keys.is_chord() && b.keys.first().norm() == keys.first().norm());
        if starts_chord && !keys.is_chord() {
            out.push(format!("{shown} starts a chord"));
        }
    }
    for (p, name) in [(Platform::Mac, "macOS"), (Platform::Windows, "Windows")] {
        if keys.0.iter().any(|s| reserved_hit(p, s).is_some()) {
            out.push(format!("{name} reserves {shown}"));
        }
    }
    out.dedup();
    out
}
