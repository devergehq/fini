//! Sender checks in the reader (15 REQ-SEC-15, REQ-SEC-16, REQ-SEC-17, D192).
//!
//! Pure decisions: the reader (fini-app) gathers the facts of a message and
//! the people the user knows, draws the one line [`check`] returns, and has
//! one-key Reply ask first when that line is red.

use super::auth::{AuthResult, ProviderVerdict};
use crate::account::CONSUMER_WEBMAIL_DOMAINS;
use crate::mail::Address;
use std::collections::{BTreeMap, BTreeSet};

/// What the provider's own verdict says of the From address. Headers the
/// sender could have written never count (REQ-SEC-13).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Auth {
    /// DMARC passed: the mail is from the domain it names.
    Pass,
    /// DMARC failed, or SPF and DKIM both did and DMARC did not pass.
    Fail,
    /// The sending server is not one the domain names (SPF failed), nothing
    /// is signed, and the domain says nothing about such mail. Forwarded mail
    /// can look the same.
    Unsigned,
    /// No verdict, no policy, or an error on the way: nothing is claimed.
    #[default]
    Unknown,
}

impl Auth {
    /// The one rule for what the provider's results say (REQ-SEC-15). A
    /// message can carry several signatures, and so several DKIM results.
    pub fn of(spf: &[AuthResult], dkim: &[AuthResult], dmarc: &[AuthResult]) -> Auth {
        use AuthResult::{Fail, Pass, SoftFail};
        if dmarc.contains(&Fail) {
            Auth::Fail
        } else if dmarc.contains(&Pass) {
            Auth::Pass
        } else if dkim.contains(&Pass) || !(spf.contains(&Fail) || spf.contains(&SoftFail)) {
            Auth::Unknown
        } else if dkim.contains(&Fail) {
            Auth::Fail
        } else {
            Auth::Unsigned
        }
    }
}

impl From<&ProviderVerdict> for Auth {
    fn from(v: &ProviderVerdict) -> Auth {
        v.results().map_or(Auth::Unknown, |r| Auth::of(r.spf.as_slice(), r.dkim.as_slice(), r.dmarc.as_slice()))
    }
}

/// What a message says about its sender.
#[derive(Clone, Debug, Default)]
pub struct SenderFacts {
    pub from: Address,
    pub reply_to: Vec<Address>,
    pub auth: Auth,
    /// The List-Id, lower case, without angle brackets.
    pub list: Option<String>,
    /// Domains whose DKIM signature the provider found valid.
    pub signed_by: Vec<String>,
}

/// The one line the reader shows about a sender.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SenderNotice {
    /// Red: the provider could not confirm the domain in From.
    Unconfirmed { domain: String },
    /// Nothing confirms the domain in From, which is one the user knows.
    NothingConfirms { domain: String },
    /// The From domain looks like one the user knows.
    Lookalike { domain: String, known: String },
    /// The name belongs to someone the user knows at another address.
    KnownName { name: String, known: String },
    /// Replies go to another organisation.
    ReplyToElsewhere { reply_to: String },
    /// The same for confirmed mail from a service in a shipped pack: many
    /// have replies sent to the person they write for. A fact, not a warning.
    ServiceReplyTo { reply_to: String },
    /// Not confirmed, but passed on by a list the user allowed.
    ViaList { list: String },
}

impl SenderNotice {
    /// Red, and Reply asks first; every other line is amber or plain.
    pub fn is_red(&self) -> bool {
        matches!(self, SenderNotice::Unconfirmed { .. })
    }

    /// Drawn in the plain secondary colour: no warning.
    pub fn is_plain(&self) -> bool {
        matches!(self, SenderNotice::ServiceReplyTo { .. })
    }

    pub fn text(&self) -> String {
        match self {
            SenderNotice::Unconfirmed { domain } => format!("This may not be from {domain}: it failed the sender check"),
            SenderNotice::NothingConfirms { domain } => format!("Nothing confirms this is from {domain}"),
            SenderNotice::Lookalike { domain, known } => format!("{domain} looks like {known} but is a different domain"),
            SenderNotice::KnownName { name, known } => format!("“{name}” is also {known}. This is another address"),
            SenderNotice::ReplyToElsewhere { reply_to } => format!("Reply-To: {reply_to}"),
            SenderNotice::ServiceReplyTo { reply_to } => format!("Replies go to {reply_to}"),
            SenderNotice::ViaList { list } => format!("Sent through the list {list}, which changed it: the sender is not confirmed"),
        }
    }
}

/// What Reply asks before it opens; `None` when it opens at once.
pub fn reply_question(notice: Option<&SenderNotice>) -> Option<String> {
    match notice {
        Some(SenderNotice::Unconfirmed { domain }) => Some(format!("This message may not be from {domain}: it failed the sender check. Reply anyway?")),
        _ => None,
    }
}

/// Mail domains anyone can get an address at, beside [`CONSUMER_WEBMAIL_DOMAINS`]:
/// two addresses there are two people, and no domain is a lookalike of one.
const PUBLIC_MAIL: &[&str] = &[
    "msn.com", "hotmail.co.uk", "hotmail.com.au", "live.com.au", "outlook.com.au", "yahoo.com", "yahoo.com.au", "yahoo.co.uk", "ymail.com", "rocketmail.com",
    "aol.com", "mac.com", "proton.me", "protonmail.com", "pm.me", "gmx.com", "gmx.net", "gmx.de", "web.de", "mail.com", "zoho.com", "hey.com", "yandex.com",
    "yandex.ru", "mail.ru", "qq.com", "163.com", "126.com", "tutanota.com", "tuta.com", "bigpond.com", "bigpond.net.au", "optusnet.com.au", "iinet.net.au",
    "tpg.com.au", "comcast.net", "verizon.net", "att.net", "btinternet.com", "orange.fr", "free.fr", "t-online.de", "libero.it",
];

pub fn is_public_mail(domain: &str) -> bool {
    CONSUMER_WEBMAIL_DOMAINS.iter().chain(PUBLIC_MAIL).any(|d| d.eq_ignore_ascii_case(domain))
}

/// The organisational (registrable) domain, by the Public Suffix List.
pub fn org_domain(domain: &str) -> String {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    psl::domain_str(&d).map(str::to_owned).unwrap_or(d)
}

/// The organisation an address belongs to; `None` at a public mail domain,
/// where the address stands only for itself.
fn organisation(email: &str) -> Option<String> {
    let o = org_domain(crate::account::domain_of(email));
    (!o.is_empty() && !is_public_mail(&o)).then_some(o)
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

/// A name to compare: no case, accents, quotes or extra spaces, "Last, First"
/// turned round, and letters that look alike made the same.
fn name_key(name: &str) -> String {
    let n = name.trim().trim_matches(['"', '\'']);
    let turned = match n.split_once(',') {
        Some((last, first)) if !first.contains(',') && !first.trim().is_empty() => format!("{first} {last}"),
        _ => n.to_owned(),
    };
    let plain: String = turned.to_lowercase().chars().filter(|c| !matches!(*c as u32, 0x300..=0x36F)).flat_map(unaccented).collect();
    skeleton(&plain.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// A lower-case Latin letter without its accent.
fn unaccented(c: char) -> impl Iterator<Item = char> {
    let s = match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĺ' | 'ļ' | 'ľ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ț' => "t",
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => "",
    };
    s.chars().chain(s.is_empty().then_some(c))
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Map common Cyrillic and Greek confusables, digit look-alikes and the
/// pairs that read as one letter to Latin, a small subset of Unicode TR39's
/// skeleton.
pub fn skeleton(s: &str) -> String {
    let one: String = s
        .chars()
        .map(|c| match c {
            'а' => 'a', 'е' => 'e', 'о' => 'o', 'р' => 'p', 'с' => 'c', 'у' => 'y', 'х' => 'x', 'і' => 'i', 'ј' => 'j',
            'ѕ' => 's', 'һ' => 'h', 'ԁ' => 'd', 'ԛ' => 'q', 'ԝ' => 'w', 'ɡ' => 'g',
            'α' => 'a', 'ο' => 'o', 'ρ' => 'p', 'ν' => 'v', 'τ' => 't', 'ι' => 'i', 'κ' => 'k', 'υ' => 'u',
            '0' => 'o', '1' => 'l', '|' => 'l',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    one.replace("rn", "m").replace("vv", "w")
}

/// How far a domain may differ from a known one and still be named.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reach {
    /// The user's own, or one they have written to.
    Known,
    /// A service in a shipped pack: closer matches only.
    Service,
}

/// The people and domains the user knows (D192): their own addresses, those
/// they have written to, and the services in the shipped packs. Someone who
/// only wrote to the user is not among them.
#[derive(Clone, Debug, Default)]
pub struct KnownSenders {
    own: BTreeSet<String>,
    written: BTreeSet<String>,
    /// Each name's addresses; a name of one word only for the user's own.
    names: BTreeMap<String, Vec<String>>,
    /// Organisations of `own` and `written`, public mail domains left out.
    orgs: BTreeSet<String>,
    services: BTreeSet<String>,
}

impl KnownSenders {
    pub fn new(own: impl IntoIterator<Item = Address>, written: impl IntoIterator<Item = Address>, services: impl IntoIterator<Item = String>) -> KnownSenders {
        let mut k = KnownSenders { services: services.into_iter().map(|d| org_domain(&d)).collect(), ..Default::default() };
        for a in own {
            k.add(&a, true);
        }
        for a in written {
            k.add(&a, false);
        }
        k
    }

    fn add(&mut self, a: &Address, own: bool) {
        let email = key(&a.email);
        if email.is_empty() || !(if own { &mut self.own } else { &mut self.written }).insert(email.clone()) {
            return;
        }
        self.orgs.extend(organisation(&email));
        let name = name_key(a.name.as_deref().unwrap_or(""));
        if name.contains(' ') || (own && !name.is_empty()) {
            self.names.entry(name).or_default().push(email);
        }
    }

    fn has(&self, email: &str) -> bool {
        let e = key(email);
        self.own.contains(&e) || self.written.contains(&e)
    }

    /// Whether mail from this address is worth a word when nothing confirms
    /// it: an organisation the user writes to or is part of, or a service. At
    /// a public mail domain only an address they have written to, or their own.
    fn matters(&self, email: &str) -> bool {
        self.has(email) || organisation(email).is_some_and(|o| self.orgs.contains(&o) || self.services.contains(&o))
    }

    /// The known domain `org` could be taken for.
    fn lookalike(&self, org: &str) -> Option<String> {
        if org.is_empty() || is_public_mail(org) || self.orgs.contains(org) || self.services.contains(org) {
            return None;
        }
        let shown = idna::domain_to_unicode(org).0;
        let known = self.orgs.iter().map(|d| (d, Reach::Known)).chain(self.services.iter().map(|d| (d, Reach::Service)));
        known.into_iter().find(|(k, reach)| looks_like(&shown, k, *reach)).map(|(k, _)| k.clone())
    }
}

fn looks_like(org: &str, known: &str, reach: Reach) -> bool {
    if skeleton(org) == skeleton(known) {
        return true;
    }
    let (Some((a, at)), Some((b, bt))) = (org.split_once('.'), known.split_once('.')) else { return false };
    if at != bt {
        return false;
    }
    // One letter from a short service name there is often another real name
    // (stride, black, apply): only slips that hardly ever make one count.
    if reach == Reach::Service && b.chars().count() < 8 {
        return b.chars().count() >= 5 && slip(a, b);
    }
    let far = match (a.chars().count().min(b.chars().count()), reach) {
        (0..=4, _) => return false,
        (5..=7, _) | (_, Reach::Service) => 1,
        _ => 2,
    };
    levenshtein(a, b) <= far
}

/// `a` is `b` with one letter doubled or two neighbours swapped.
fn slip(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if a.len() == b.len() + 1 {
        return same > 0 && a[same] == a[same - 1] && a[same + 1..] == b[same..];
    }
    a.len() == b.len() && same + 1 < a.len() && a[same] == b[same + 1] && a[same + 1] == b[same] && a[same + 2..] == b[same + 2..]
}

/// The one line to show about a sender, if any (REQ-SEC-15, REQ-SEC-16,
/// D192). `list_allowed`: the user allowed this List-Id in a Screener that is
/// on. Red wins; of the amber ones the first that applies is shown.
pub fn check(f: &SenderFacts, known: &KnownSenders, list_allowed: bool) -> Option<SenderNotice> {
    let from = key(&f.from.email);
    let domain = crate::account::domain_of(&from).to_owned();
    let org = org_domain(&domain);
    // Through a list the user allowed, signed by the list's own domain. A
    // List-Id alone proves nothing: anyone can write one.
    let list = f.list.as_deref().filter(|l| list_allowed && f.signed_by.iter().any(|d| org_domain(d) == org_domain(l)));
    if f.auth == Auth::Fail && (list.is_none() || known.own.contains(&from)) {
        return Some(SenderNotice::Unconfirmed { domain: display_domain(&domain) });
    }
    if f.auth == Auth::Unsigned && known.matters(&from) {
        return Some(SenderNotice::NothingConfirms { domain: display_domain(&domain) });
    }
    if let Some(k) = known.lookalike(&org) {
        let domain = idna::domain_to_ascii(&domain).unwrap_or(domain);
        return Some(SenderNotice::Lookalike { domain, known: k });
    }
    if let Some(n) = known_name(f, known, &from, &org) {
        return Some(n);
    }
    if let Some(l) = list {
        return (f.auth == Auth::Fail).then(|| SenderNotice::ViaList { list: l.to_owned() });
    }
    let elsewhere = f.reply_to.iter().find(|r| {
        let o = org_domain(r.domain());
        !o.is_empty() && o != org && !known.has(&r.email)
    })?;
    let reply_to = display_address(&elsewhere.email);
    if f.auth == Auth::Pass && known.services.contains(&org) {
        return Some(SenderNotice::ServiceReplyTo { reply_to });
    }
    Some(SenderNotice::ReplyToElsewhere { reply_to })
}

fn known_name(f: &SenderFacts, known: &KnownSenders, from: &str, org: &str) -> Option<SenderNotice> {
    if known.has(from) {
        return None;
    }
    let name = f.from.name.as_deref()?.trim();
    let theirs = known.names.get(&name_key(name))?;
    let from_org = organisation(from);
    // Another address in the same organisation.
    if from_org.is_some() && theirs.iter().any(|e| organisation(e) == from_org) {
        return None;
    }
    // Confirmed mail from an organisation the user writes to, or from a
    // service that sends under people's names.
    if f.auth == Auth::Pass && from_org.is_some() && (known.orgs.contains(org) || known.services.contains(org)) {
        return None;
    }
    Some(SenderNotice::KnownName { name: name.to_owned(), known: theirs[0].clone() })
}

// ------------------------------------------------------------ REQ-SEC-17

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Script {
    Common,
    Latin,
    Cyrillic,
    Greek,
    Other,
}

fn script_of(c: char) -> Script {
    match c as u32 {
        0x30..=0x39 | 0x2D | 0x2E | 0x5F => Script::Common,
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F | 0x1E00..=0x1EFF => Script::Latin,
        0x370..=0x3FF | 0x1F00..=0x1FFF => Script::Greek,
        0x400..=0x52F => Script::Cyrillic,
        _ => Script::Other,
    }
}

/// True when a domain label mixes scripts (e.g. Latin with Cyrillic).
pub fn is_mixed_script(domain: &str) -> bool {
    domain.split('.').any(|label| {
        let mut seen: Option<Script> = None;
        for s in label.chars().map(script_of).filter(|s| *s != Script::Common) {
            match seen {
                None => seen = Some(s),
                Some(p) if p != s => return true,
                _ => {}
            }
        }
        false
    })
}

/// How a domain is shown in From, Reply-To and link hovers: punycode when
/// it mixes scripts, as written otherwise.
pub fn display_domain(domain: &str) -> String {
    if is_mixed_script(domain) {
        idna::domain_to_ascii(domain).unwrap_or_else(|_| domain.to_owned())
    } else {
        domain.to_ascii_lowercase()
    }
}

/// A domain in the letters a mail header may have.
pub fn ascii_domain(domain: &str) -> String {
    idna::domain_to_ascii(domain).unwrap_or_else(|_| domain.to_owned()).chars().filter(|c| c.is_ascii_alphanumeric() || "-._".contains(*c)).take(253).collect()
}

/// An address for display, with its domain made safe.
pub fn display_address(email: &str) -> String {
    match email.rsplit_once('@') {
        Some((l, d)) => format!("{l}@{}", display_domain(d)),
        None => email.to_owned(),
    }
}

/// What the link hover and the open confirmation show.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LinkDisplay {
    /// The real destination host, display-safe.
    pub real_host: String,
    /// Set when the visible text is a URL whose host differs from `href`.
    pub mismatch_warning: Option<String>,
}

/// REQ-SEC-17: check a link's visible text against its `href`.
pub fn check_link(visible_text: &str, href: &str) -> LinkDisplay {
    let real = super::remote::http_host(href).unwrap_or_default();
    let real_host = display_domain(&real);
    let text = visible_text.trim();
    let shown = super::remote::http_host(text).or_else(|| {
        // Bare "bank.com/login" style text.
        let first = text.split(['/', ' ']).next().unwrap_or("");
        (first.contains('.') && !first.contains('@')).then(|| first.to_ascii_lowercase())
    });
    let mismatch_warning = shown.filter(|s| !s.is_empty() && !real.is_empty() && display_domain(s) != real_host).map(|s| {
        format!("This link shows {} but goes to {real_host}", display_domain(&s))
    });
    LinkDisplay { real_host, mismatch_warning }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, email: &str) -> Address {
        Address::new((!name.is_empty()).then_some(name), email)
    }

    fn known() -> KnownSenders {
        KnownSenders::new(
            [a("Pat Example", "pat@fini-user.com.au")],
            [a("Jane Smith", "jane@acme.com.au"), a("PayPal", "service@paypal.com"), a("Ana Gómez", "ana@gmail.com"), a("Kim", "kim@harbourside.com"), a("", "x@tiny.com")],
            ["paypal.com", "github.com", "microsoft.com", "slack.com", "stripe.com", "apple.com", "xero.com", "accounts.google.com"].map(String::from),
        )
    }

    fn facts(from: Address, auth: Auth) -> SenderFacts {
        SenderFacts { from, auth, ..Default::default() }
    }

    fn line(from: Address, auth: Auth) -> Option<String> {
        check(&facts(from, auth), &known(), false).map(|n| n.text())
    }

    /// REQ-SEC-16: the three fixtures each warn; a normal message from the
    /// contact shows nothing.
    #[test]
    fn sec_16_display_name_lookalike_and_reply_to_warnings() {
        assert_eq!(line(a("Jane Smith", "jane.smith.ceo@gmail.com"), Auth::Pass).as_deref(), Some("“Jane Smith” is also jane@acme.com.au. This is another address"));
        assert_eq!(line(a("Billing", "billing@paypa1.com"), Auth::Pass).as_deref(), Some("paypa1.com looks like paypal.com but is a different domain"));
        let mut f = facts(a("Jane Smith", "jane@acme.com.au"), Auth::Pass);
        f.reply_to = vec![a("", "jane@acme-payments.example")];
        assert_eq!(check(&f, &known(), false).unwrap().text(), "Reply-To: jane@acme-payments.example");
        f.reply_to = vec![a("", "accounts@mail.acme.com.au")];
        assert_eq!(check(&f, &known(), false), None, "the same organisation");
        // A confusable IDN of a known domain, named in punycode, also when it arrives encoded.
        for d in ["раypal.com", "xn--ypal-43d9g.com"] {
            let l = line(a("", &format!("x@{d}")), Auth::Pass);
            assert_eq!(l.as_deref(), Some("xn--ypal-43d9g.com looks like paypal.com but is a different domain"));
        }
    }

    #[test]
    fn sec_16_names_are_compared_without_case_accents_or_order() {
        for n in ["JANE  SMITH", "Smith, Jane", "\"Jane Smith\"", "Jáne Smith"] {
            assert!(line(a(n, "j@other.example"), Auth::Pass).is_some(), "{n}");
        }
        assert!(line(a("Ana Gomez", "ana@other.example"), Auth::Pass).is_some());
        // One word is too little, but for the user's own name.
        assert_eq!(line(a("Kim", "kim@other.example"), Auth::Pass), None);
        let own = KnownSenders::new([a("Pat", "pat@fini-user.com.au")], [], []);
        assert!(check(&facts(a("pat", "pat@other.example"), Auth::Pass), &own, false).is_some());
    }

    #[test]
    fn sec_16_a_known_name_from_the_same_organisation_or_a_service_is_quiet() {
        assert_eq!(line(a("Jane Smith", "jane.smith@mail.acme.com.au"), Auth::Unknown), None, "her other address at work");
        assert_eq!(line(a("Jane Smith", "notifications@github.com"), Auth::Pass), None, "a service");
        assert!(line(a("Jane Smith", "notifications@github.com"), Auth::Unknown).is_some(), "not confirmed as the service");
        assert_eq!(line(a("Jane Smith", "jane@harbourside.com"), Auth::Pass), None, "an organisation the user writes to");
        assert!(line(a("Jane Smith", "jane@harbourside.com"), Auth::Unknown).is_some());
        // Everyone can have an address at a public mail domain.
        assert!(line(a("Ana Gómez", "ana.gomez.2@gmail.com"), Auth::Pass).is_some());
        assert!(line(a("Jane Smith", "jane@gmail.com"), Auth::Pass).is_some());
        // Written to at this address: known.
        assert_eq!(line(a("Someone Else", "ANA@gmail.com"), Auth::Unknown), None);
    }

    #[test]
    fn sec_16_lookalikes_by_length_and_kind_of_known_domain() {
        let look = |d: &str| matches!(check(&facts(a("", &format!("x@{d}")), Auth::Pass), &known(), false), Some(SenderNotice::Lookalike { .. }));
        assert!(look("harboursyde.com") && look("harbuorside.com"), "two changes, from eight letters");
        assert!(!look("harbursyd.com"), "three changes");
        assert!(look("poypal.com") && !look("poypol.com"), "one change, up to seven letters");
        assert!(look("mikrosoft.com") && !look("mikrosofd.com"), "a service from eight letters: one change, not two");
        for d in ["stripee.com", "sstripe.com", "stirpe.com", "slakc.com", "slackk.com", "appple.com", "aplpe.com", "githubb.com", "gihtub.com", "s1ack.com", "app1e.com"] {
            assert!(look(d), "{d}: a letter doubled, two swapped, or one that looks alike");
        }
        for d in ["strike.com", "stride.com", "strive.com", "stack.com", "black.com", "apply.com", "ample.com", "gthub.com", "gitlab.com", "xerro.com"] {
            assert!(!look(d), "{d}: a name of its own");
        }
        assert!(!look("tony.com") && !look("tini.com"), "under five letters only letters that look alike");
        assert!(look("xer0.com"));
        assert!(!look("gmial.com") && !look("gmail.com"), "public mail domains are not compared with");
        let near = KnownSenders::new([], [a("", "x@yahoot.com")], []);
        assert_eq!(check(&facts(a("", "x@yahoo.com"), Auth::Pass), &near, false), None, "nor named");
        assert!(!look("mail.paypal.com") && !look("docs.google.com"), "known, or under a known one");
        assert!(!look("paypal.example"), "another ending is another name");
    }

    #[test]
    fn sec_15_a_list_needs_its_own_signature_and_the_users_yes() {
        let list = SenderFacts { list: Some("dev.lists.example.org".into()), signed_by: vec!["example.org".into()], ..facts(a("Ada Byron", "ada@strict.example"), Auth::Fail) };
        let red = Some(SenderNotice::Unconfirmed { domain: "strict.example".into() });
        assert_eq!(check(&list, &known(), true), Some(SenderNotice::ViaList { list: "dev.lists.example.org".into() }));
        assert_eq!(check(&list, &known(), false), red, "not allowed by the user");
        assert_eq!(check(&SenderFacts { signed_by: vec!["evil.example".into()], ..list.clone() }, &known(), true), red, "signed by someone else");
        assert_eq!(check(&SenderFacts { signed_by: vec![], ..list.clone() }, &known(), true), red, "not signed");
        // The user's own address stays red, also through a list.
        let own = SenderFacts { from: a("Pat Example", "pat@fini-user.com.au"), ..list.clone() };
        assert!(check(&own, &known(), true).unwrap().is_red());
        // A list's Reply-To is the list's business.
        let ok = SenderFacts { auth: Auth::Pass, reply_to: vec![a("", "dev@lists.example.org")], ..list };
        assert_eq!(check(&ok, &known(), true), None);
        assert!(matches!(check(&ok, &known(), false), Some(SenderNotice::ReplyToElsewhere { .. })));
    }

    #[test]
    fn sec_15_red_wins_and_nothing_is_said_without_a_verdict() {
        let mut f = facts(a("Jane Smith", "jane@paypa1.com"), Auth::Fail);
        f.reply_to = vec![a("", "x@evil.example")];
        assert!(check(&f, &known(), false).unwrap().is_red());
        assert_eq!(line(a("New Person", "new@nowhere.example"), Auth::Unknown), None);
    }

    #[test]
    fn sec_15_the_one_rule_for_the_providers_results() {
        use AuthResult::*;
        for (spf, dkim, dmarc, want) in [
            (Pass, Pass, Fail, Auth::Fail),
            (Fail, Fail, Pass, Auth::Pass),
            (Fail, Fail, None, Auth::Fail),
            (SoftFail, Fail, None, Auth::Fail),
            (Fail, None, None, Auth::Unsigned),
            (SoftFail, None, TempError, Auth::Unsigned),
            (Fail, Pass, None, Auth::Unknown),
            (Pass, Fail, None, Auth::Unknown),
            (None, None, None, Auth::Unknown),
            (TempError, None, None, Auth::Unknown),
        ] {
            assert_eq!(Auth::of(&[spf], &[dkim], &[dmarc]), want, "{spf:?} {dkim:?} {dmarc:?}");
        }
        assert_eq!(Auth::of(&[], &[], &[]), Auth::Unknown);
        assert_eq!(Auth::of(&[], &[Fail], &[]), Auth::Unknown, "without an SPF result nothing is claimed");
        assert_eq!(Auth::of(&[Fail], &[Fail, Pass], &[]), Auth::Unknown, "one good signature is enough");
    }

    #[test]
    fn sec_15_unsigned_mail_is_named_only_for_domains_the_user_knows() {
        let says = |e: &str| line(a("Jane Smith", e), Auth::Unsigned);
        for d in ["jane@acme.com.au", "new@acme.com.au", "boss@fini-user.com.au", "billing@post.xero.com"] {
            assert_eq!(says(d), Some(format!("Nothing confirms this is from {}", d.split('@').nth(1).unwrap())), "before the name line");
        }
        assert_eq!(says("ana@gmail.com").as_deref(), Some("Nothing confirms this is from gmail.com"), "written to");
        assert_eq!(line(a("Bob", "bob@gmail.com"), Auth::Unsigned), None);
        assert_eq!(line(a("New Person", "new@nowhere.example"), Auth::Unsigned), None);
        assert!(says("jane@nowhere.example").unwrap().contains("another address"), "the other lines still apply");
        assert!(!check(&facts(a("", "jane@acme.com.au"), Auth::Unsigned), &known(), false).unwrap().is_red());
    }

    /// REQ-SEC-17: mixed-script domains show as punycode; a link whose text
    /// is a URL on another host shows the real host and a warning.
    #[test]
    fn sec_17_punycode_and_link_mismatch() {
        assert_eq!(display_domain("аpple.com"), "xn--pple-43d.com");
        assert_eq!(display_address("support@аpple.com"), "support@xn--pple-43d.com");
        assert_eq!(display_domain("apple.com"), "apple.com");
        assert_eq!(display_domain("münchen.de"), "münchen.de", "single-script IDN shown as written");
        let l = check_link("https://bank.com", "https://bank.evil.example/login");
        assert_eq!(l.real_host, "bank.evil.example");
        assert_eq!(l.mismatch_warning.as_deref(), Some("This link shows bank.com but goes to bank.evil.example"));
        assert_eq!(check_link("https://bank.com/x", "https://bank.com/y").mismatch_warning, None);
        assert_eq!(check_link("Click here", "https://bank.evil.example").mismatch_warning, None);
    }
}
