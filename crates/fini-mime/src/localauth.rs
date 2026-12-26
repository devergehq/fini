//! Local DKIM and DMARC-alignment re-verification with mail-auth (REQ-SEC-14, REQ-RDR-20).
//!
//! Runs at **sync time**: [`verify_at_sync`] asks a [`TxtSource`] for the DKIM
//! key and DMARC records, then runs mail-auth against those answers only.
//! mail-auth gets a resolver with no name servers, so a record we did not
//! supply cannot turn into a network query. The result is stored with the
//! message ([`LocalAuthResult`] is serialisable), and the display path
//! ([`crate::metadata`]) takes the stored value, so opening a message has no
//! way to make a lookup. SPF is never checked locally (D4, D61).

use crate::authres::AuthStatus;
use crate::headers::{address_domain, first, parse_header_section};
use mail_auth::dkim::{DomainKey, Signature};
use mail_auth::dmarc::DmarcRecord as Dmarc;
use mail_auth::dns::{DnsCache, NoCache, Parameters, ResolverCache, TxtRecord, TxtRecordParser};
use mail_auth::hickory_resolver::config::{ResolverConfig, ResolverOpts};
use mail_auth::{AuthenticatedMessage, DkimResult, DmarcResult, MessageAuthenticator, SpfOutput};
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Answers DNS TXT questions at sync time. Production wraps the system resolver;
/// tests use a map and count queries.
pub trait TxtSource {
    /// TXT strings at `name` (no trailing dot), each with its character strings joined.
    fn txt(&self, name: &str) -> Option<Vec<String>>;

    /// As [`TxtSource::txt`], giving up after `limit` if that is sooner.
    fn txt_within(&self, name: &str, _limit: Duration) -> Option<Vec<String>> {
        self.txt(name)
    }
}

/// One locally verified DKIM signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDkim {
    pub domain: String,
    pub selector: String,
    pub status: AuthStatus,
}

/// The stored result of local re-verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalAuthResult {
    pub dkim: Vec<LocalDkim>,
    /// DMARC with DKIM alignment only (SPF is not evaluated locally).
    pub dmarc: Option<AuthStatus>,
    pub dmarc_domain: Option<String>,
}

#[derive(Default)]
struct MapCache(Mutex<HashMap<Box<str>, TxtRecord>>);

impl ResolverCache<Box<str>, TxtRecord> for MapCache {
    fn get<Q>(&self, name: &Q) -> Option<TxtRecord>
    where
        Box<str>: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.lock().unwrap().get(name).cloned()
    }
    fn remove<Q>(&self, name: &Q) -> Option<TxtRecord>
    where
        Box<str>: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.lock().unwrap().remove(name)
    }
    fn insert(&self, key: Box<str>, value: TxtRecord, _valid_until: Instant) {
        self.0.lock().unwrap().insert(key, value);
    }
}

struct Caches {
    txt: MapCache,
}

impl DnsCache for Caches {
    type Txt = MapCache;
    type Mx = NoCache;
    type Ipv4 = NoCache;
    type Ipv6 = NoCache;
    type Ptr = NoCache;
    fn txt(&self) -> Option<&MapCache> {
        Some(&self.txt)
    }
    fn mx(&self) -> Option<&NoCache> {
        None
    }
    fn ipv4(&self) -> Option<&NoCache> {
        None
    }
    fn ipv6(&self) -> Option<&NoCache> {
        None
    }
    fn ptr(&self) -> Option<&NoCache> {
        None
    }
}

fn fqdn(name: &str) -> Box<str> {
    let mut s = name.trim_end_matches('.').to_ascii_lowercase();
    s.push('.');
    s.into_boxed_str()
}

fn add<T>(caches: &Caches, answer: Option<Vec<String>>, name: &str)
where
    T: TxtRecordParser + Into<TxtRecord> + mail_auth::dns::UnwrapTxtRecord,
{
    let key = fqdn(name);
    let until = Instant::now() + Duration::from_secs(3600);
    let rec: TxtRecord = match answer {
        Some(records) => {
            let bytes: Vec<Vec<u8>> = records.into_iter().map(|r| r.into_bytes()).collect();
            T::parse_records(&bytes).into()
        }
        None => TxtRecord::Error(mail_auth::Error::Dns(mail_auth::DnsError::RecordNotFound(
            mail_auth::hickory_resolver::proto::op::ResponseCode::NXDomain),
        )),
    };
    caches.txt.insert(key, rec, until);
}

fn map_dkim(r: &DkimResult) -> AuthStatus {
    match r {
        DkimResult::Pass => AuthStatus::Pass,
        // A body altered after signing is a verification failure (RFC 6376 §6.3 PERMFAIL),
        // shown as "fail" beside the provider's result (REQ-RDR-20).
        DkimResult::Neutral(mail_auth::Error::Dkim(mail_auth::dkim::DkimError::BodyHashMismatch)) => {
            AuthStatus::Fail
        }
        DkimResult::Neutral(_) => AuthStatus::Neutral,
        DkimResult::Fail(_) => AuthStatus::Fail,
        DkimResult::PermError(_) => AuthStatus::PermError,
        DkimResult::TempError(_) => AuthStatus::TempError,
        DkimResult::None => AuthStatus::None,
    }
}

fn map_dmarc(r: &DmarcResult) -> AuthStatus {
    match r {
        DmarcResult::Pass => AuthStatus::Pass,
        DmarcResult::Fail(_) => AuthStatus::Fail,
        DmarcResult::TempError(_) => AuthStatus::TempError,
        DmarcResult::PermError(_) => AuthStatus::PermError,
        DmarcResult::None => AuthStatus::None,
    }
}

/// The signatures of one message that are checked. Real mail has one to four.
pub const MOST_SIGNATURES: usize = 8;
/// The time all lookups for one message may take together.
pub const MOST_TIME: Duration = Duration::from_secs(10);

/// Whether DNS can hold `name` (RFC 1035 §2.3.4).
fn in_dns(name: &str) -> bool {
    let name = name.trim_end_matches('.');
    name.len() <= 253 && name.split('.').all(|l| (1..=63).contains(&l.len()))
}

/// The names a DMARC check of `domain` asks for (RFC 9989 §4.10): its own,
/// then its parents, from the seventh label on if there are more. At most 8.
fn dmarc_names(domain: &str) -> Vec<String> {
    let labels: Vec<&str> = domain.split('.').collect();
    let n = labels.len();
    (0..n).filter(|i| *i == 0 || n - i <= 7).map(|i| format!("_dmarc.{}", labels[i..].join("."))).collect()
}

/// Where the key of `s` is.
fn key_name(s: &Signature) -> String {
    format!("{}._domainkey.{}", s.s, s.d)
}

/// The lookups for one message, within its time.
struct Lookups<'a> {
    src: &'a dyn TxtSource,
    until: Instant,
    caches: &'a Caches,
}

impl Lookups<'_> {
    /// Ask for `name`. False if it was not answered because it cannot exist
    /// or the time is used up: what depends on it is then not checked.
    fn ask<T>(&self, name: &str) -> bool
    where
        T: TxtRecordParser + Into<TxtRecord> + mail_auth::dns::UnwrapTxtRecord,
    {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() || !in_dns(name) {
            return false;
        }
        let answer = self.src.txt_within(name, left);
        if answer.is_none() && Instant::now() >= self.until {
            return false;
        }
        add::<T>(self.caches, answer, name);
        true
    }
}

/// Verify DKIM signatures and DMARC (DKIM alignment) of `raw`, using only `src` for DNS.
///
/// One message costs at most [`MOST_SIGNATURES`] and 8 DMARC lookups, and
/// [`MOST_TIME`]. Further signatures are ignored. What is not looked up in that
/// time is left out of the result: not checked, neither passed nor failed.
pub fn verify_at_sync(raw: &[u8], src: &dyn TxtSource) -> LocalAuthResult {
    verify_within(raw, src, MOST_TIME)
}

fn verify_within(raw: &[u8], src: &dyn TxtSource, time: Duration) -> LocalAuthResult {
    let Some(msg) = AuthenticatedMessage::parse(raw) else {
        return LocalAuthResult::default();
    };
    let caches = Caches { txt: MapCache::default() };
    let lookups = Lookups { src, until: Instant::now() + time, caches: &caches };
    let headers = parse_header_section(raw);

    // DMARC records first: a signature's slow domain does not take their time.
    let from_domain = first(&headers, "From").and_then(|h| address_domain(&h.value)).filter(|d| in_dns(d));
    let mut dmarc_asked = true;
    for name in from_domain.iter().flat_map(|d| dmarc_names(d)) {
        dmarc_asked &= lookups.ask::<Dmarc>(&name);
    }
    // The key of each signature. Those beyond the most are ignored, as the
    // parser does with more than 16.
    let (first, ignored) = msg.dkim_signatures().split_at(msg.dkim_signatures().len().min(MOST_SIGNATURES));
    let unasked: Vec<String> = first.iter().map(|h| key_name(&h.header)).filter(|n| !lookups.ask::<DomainKey>(n)).collect();
    let ignored: Vec<String> = ignored.iter().map(|h| key_name(&h.header)).collect();

    // A resolver with no name servers: any lookup not answered from the cache fails.
    let auth = MessageAuthenticator::new(ResolverConfig::from_parts(None, vec![], vec![]), ResolverOpts::default())
        .expect("empty resolver builds");

    let mut dkim_out = pollster::block_on(auth.verify_dkim(Parameters::new(&msg).with_cache(&caches)));
    dkim_out.retain(|o| !o.signature().map(key_name).is_some_and(|n| unasked.contains(&n) || ignored.contains(&n)));
    let dkim: Vec<LocalDkim> = dkim_out
        .iter()
        .map(|o| {
            let (domain, selector) = o
                .signature()
                .map(|s| (s.d.to_ascii_lowercase(), s.s.to_string()))
                .unwrap_or_default();
            LocalDkim {
                domain,
                selector,
                status: map_dkim(o.result()),
            }
        })
        .collect();

    let mut dmarc = None;
    if let Some(d) = &from_domain {
        let spf = SpfOutput::new(d.clone());
        let params = mail_auth::dmarc::verify::DmarcParameters::new(&msg, &dkim_out, d, &spf);
        let out = pollster::block_on(auth.verify_dmarc(Parameters::new(params).with_cache(&caches)));
        // DKIM alignment only: SPF is not evaluated locally.
        dmarc = Some(match out.dkim_result() {
            DmarcResult::None if !out.domain().is_empty() => AuthStatus::Fail,
            r => map_dmarc(r),
        });
        if out.domain().is_empty() {
            dmarc = Some(AuthStatus::None);
        }
        // A record or a signature not looked up could have changed this.
        if !dmarc_asked || (!unasked.is_empty() && dmarc != Some(AuthStatus::Pass)) {
            dmarc = None;
        }
    }
    LocalAuthResult {
        dkim,
        dmarc,
        dmarc_domain: from_domain,
    }
}

/// The production [`TxtSource`]: DNS TXT queries through the **system resolver**
/// (`/etc/resolv.conf`, or the macOS SystemConfiguration store, via hickory), the only
/// sender-naming DNS traffic REQ-USR-10 (c) and REQ-SEC-27 (c) allow. It is called only from
/// [`verify_at_sync`], which runs when a message is synced, never when it is opened.
///
/// Each lookup runs on its own short-lived thread with a current-thread tokio runtime, so
/// it is safe to call from synchronous code, from `spawn_blocking`, or from a thread that is
/// already inside another runtime (a nested `block_on` would panic).
pub struct SystemTxtSource {
    timeout: Duration,
    queries: std::sync::atomic::AtomicU64,
}

impl Default for SystemTxtSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemTxtSource {
    pub fn new() -> Self {
        Self::with_timeout(Duration::from_secs(5))
    }

    /// As [`SystemTxtSource::new`], giving up on a lookup after `timeout` (it then reads as
    /// "no record", so the signature verifies as `TempError`/`None`, never `Pass`).
    pub fn with_timeout(timeout: Duration) -> Self {
        SystemTxtSource { timeout, queries: std::sync::atomic::AtomicU64::new(0) }
    }

    /// TXT queries made so far (diagnostics and tests).
    pub fn queries(&self) -> u64 {
        self.queries.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl TxtSource for SystemTxtSource {
    fn txt(&self, name: &str) -> Option<Vec<String>> {
        self.txt_within(name, self.timeout)
    }

    fn txt_within(&self, name: &str, limit: Duration) -> Option<Vec<String>> {
        use mail_auth::hickory_resolver::proto::rr::RData;
        use mail_auth::hickory_resolver::TokioResolver;
        self.queries.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let fq = format!("{}.", name.trim_end_matches('.'));
        let timeout = self.timeout.min(limit);
        std::thread::scope(|s| {
            s.spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
                rt.block_on(async move {
                    let resolver = TokioResolver::builder_tokio().ok()?.build().ok()?;
                    let lookup = tokio::time::timeout(timeout, resolver.txt_lookup(fq)).await.ok()?.ok()?;
                    let out: Vec<String> = lookup
                        .answers()
                        .iter()
                        .filter_map(|r| match &r.data {
                            RData::TXT(t) => Some(t.txt_data.iter().map(|p| String::from_utf8_lossy(p)).collect::<String>()),
                            _ => None,
                        })
                        .collect();
                    if out.is_empty() { None } else { Some(out) }
                })
            })
            .join()
            .ok()
            .flatten()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes all the time it is given, `quick` lookups in.
    struct Slow {
        quick: usize,
        asked: Mutex<Vec<(String, Duration)>>,
    }

    impl TxtSource for Slow {
        fn txt(&self, _: &str) -> Option<Vec<String>> {
            unreachable!("asked without a limit")
        }
        fn txt_within(&self, name: &str, limit: Duration) -> Option<Vec<String>> {
            let mut asked = self.asked.lock().unwrap();
            if asked.len() >= self.quick {
                std::thread::sleep(limit);
            }
            asked.push((name.into(), limit));
            name.starts_with("_dmarc.example").then(|| vec!["v=DMARC1; p=reject".into()])
        }
    }

    /// The time is for all of a message's lookups, not for each.
    #[test]
    fn rdr_20_one_time_limit_for_all_lookups_of_a_message() {
        let sig = |i: usize| format!("DKIM-Signature: v=1; a=rsa-sha256; c=relaxed/relaxed; d=example.com; s=s{i}; h=from; bh=aGk=; b=aGk=\r\n");
        let raw = format!("{}From: a@example.com\r\n\r\nhi\r\n", (0..6).map(sig).collect::<String>());
        let limit = Duration::from_millis(300);
        // The two DMARC names answer, the first key never does.
        let slow = Slow { quick: 2, asked: Mutex::default() };
        let r = verify_within(raw.as_bytes(), &slow, limit);
        let asked = slow.asked.into_inner().unwrap();
        assert_eq!(asked.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["_dmarc.example.com", "_dmarc.com", "s0._domainkey.example.com"]);
        assert!(asked[2].1 <= limit);
        assert_eq!((r.dkim.len(), r.dmarc), (0, None), "not checked");
        // Not even DMARC.
        let slow = Slow { quick: 0, asked: Mutex::default() };
        let r = verify_within(raw.as_bytes(), &slow, limit);
        assert_eq!(slow.asked.into_inner().unwrap().len(), 1);
        assert_eq!((r.dkim.len(), r.dmarc), (0, None));
        // Nor for a message without a signature.
        let slow = Slow { quick: 1, asked: Mutex::default() };
        assert_eq!(verify_within(b"From: a@mail.example.com\r\n\r\nhi\r\n", &slow, limit).dmarc, None);
    }
}
