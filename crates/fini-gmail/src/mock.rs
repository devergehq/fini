//! A local mock of the Gmail API and Google's OAuth endpoints, for tests only
//! (feature `test-support`). It binds `127.0.0.1:0`, seeds its mailbox from recorded JSON
//! fixtures in Google's documented shapes (`fixtures/`), keeps a history log so
//! `history.list` behaves like Gmail's, and records every request.
//!
//! It never contacts Google.

use crate::oauth::GoogleEndpoints;
use crate::wire::*;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

pub mod fixtures {
    pub const MAILBOX: &str = include_str!("../fixtures/mailbox.json");
    pub const LABELS: &str = include_str!("../fixtures/labels.json");
    pub const SEND_AS: &str = include_str!("../fixtures/send_as.json");
    pub const ERROR_401: &str = include_str!("../fixtures/error_401.json");
    pub const ERROR_404: &str = include_str!("../fixtures/error_404.json");
    pub const ERROR_429: &str = include_str!("../fixtures/error_429.json");
    pub const ERROR_403_RATE: &str = include_str!("../fixtures/error_403_rate.json");
    pub const TOKEN_RESPONSE: &str = include_str!("../fixtures/token_response.json");
    pub const PROFILE: &str = include_str!("../fixtures/profile.json");
    pub const HISTORY_LIST: &str = include_str!("../fixtures/history_list.json");
    pub const MESSAGES_LIST: &str = include_str!("../fixtures/messages_list.json");
    pub const MESSAGE_METADATA: &str = include_str!("../fixtures/message_metadata.json");

    pub fn token_error(code: &str) -> String {
        match code {
            "invalid_grant" => include_str!("../fixtures/token_error_invalid_grant.json").into(),
            "invalid_client" => include_str!("../fixtures/token_error_invalid_client.json").into(),
            "deleted_client" => include_str!("../fixtures/token_error_deleted_client.json").into(),
            "admin_policy_enforced" => include_str!("../fixtures/token_error_admin_policy_enforced.json").into(),
            "unauthorized_client" => include_str!("../fixtures/token_error_unauthorized_client.json").into(),
            other => format!("{{\"error\":\"{other}\"}}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LoggedRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    /// The `Host` header the client sent.
    pub host: String,
    pub at: tokio::time::Instant,
    /// The `client_id` presented, for token requests.
    pub client_id: Option<String>,
    /// The request body as text.
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct MockMessage {
    pub id: String,
    pub thread_id: String,
    pub labels: BTreeSet<String>,
    pub raw: Vec<u8>,
    pub internal_date: i64,
    pub snippet: String,
}

#[derive(Clone, Debug)]
struct Scripted {
    method: Option<String>,
    path_contains: String,
    status: u16,
    body: String,
    retry_after_secs: Option<u64>,
    remaining: usize,
    /// Close the connection instead of answering.
    hang_up: bool,
    /// Keep the connection open and never answer.
    stall: bool,
}

/// Marks a response the mock does not send: it closes the connection.
#[derive(Clone)]
struct HangUp;

/// Marks a request the mock never answers.
#[derive(Clone)]
struct Stall;

#[derive(Clone, Debug)]
struct AuthCode {
    client_id: String,
    challenge: String,
    redirect_uri: String,
    scope: String,
}

#[derive(Default)]
pub struct MockState {
    pub messages: BTreeMap<String, MockMessage>,
    pub labels: Vec<Label>,
    history: Vec<History>,
    next_history: u64,
    min_valid_history: u64,
    drafts: BTreeMap<String, String>,
    pub send_as: Vec<SendAs>,
    /// client_id → secret
    clients: HashMap<String, String>,
    /// client_id → the error its token requests return (deleted/disabled client).
    client_errors: HashMap<String, String>,
    /// refresh token → client_id
    refresh_tokens: HashMap<String, String>,
    access_tokens: BTreeSet<String>,
    /// token (refresh or access) → the scopes it was granted
    token_scopes: HashMap<String, String>,
    /// What the user leaves ticked on the consent page; all that was asked when unset.
    pub consent_scope: Option<String>,
    /// The Google account the user picks on the consent page (the ID token's `email`).
    pub consent_email: Option<String>,
    /// The primary calendar's events, as the API returns them.
    pub events: Vec<serde_json::Value>,
    /// The account's calendar list as the API returns it; its own calendar and
    /// a colleague's, not ticked, when unset.
    pub calendar_list: Option<Vec<serde_json::Value>>,
    /// The events of the other calendars, by calendar id.
    pub other_events: HashMap<String, Vec<serde_json::Value>>,
    /// Calendar lists end their page after this many items.
    pub calendar_page: Option<usize>,
    codes: HashMap<String, AuthCode>,
    authorize_error: Option<String>,
    refresh_token_expires_in: Option<u64>,
    scripted: VecDeque<Scripted>,
    pub requests: Vec<LoggedRequest>,
    counter: u64,
    /// "Now" for `newer_than:` searches; the system clock when unset.
    pub now_ms: Option<i64>,
    /// Messages that `messages.list` leaves out, though each answers by its id.
    pub unlisted: BTreeSet<String>,
    /// `messages.list` of this label answers 500.
    pub label_list_fails: Option<String>,
    /// Refuse calls above this many quota units in any 60 seconds of tokio time, as Gmail
    /// does. A refused call is not counted.
    pub quota_per_min: Option<u32>,
    spent: VecDeque<(tokio::time::Instant, u32)>,
    /// The list of drafts is behind: it has none, though each draft answers.
    pub drafts_list_lags: bool,
}

/// The few Gmail search operators Fini sends (`in:inbox`, `newer_than:Nd`, `from:address`), all ANDed.
fn matches_query(m: &MockMessage, query: &str, now_ms: Option<i64>) -> bool {
    let now = now_ms.unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
    });
    query.split_whitespace().all(|term| {
        if let Some(l) = term.strip_prefix("in:") {
            m.labels.contains(&l.to_ascii_uppercase())
        } else if let Some(d) = term.strip_prefix("newer_than:").and_then(|d| d.strip_suffix('d')).and_then(|d| d.parse::<i64>().ok()) {
            m.internal_date >= now - d * 24 * 3600 * 1000
        } else if let Some(id) = term.strip_prefix("rfc822msgid:") {
            headers_of(&m.raw).iter().any(|h| h.name.eq_ignore_ascii_case("Message-ID") && h.value.trim().trim_matches(['<', '>']) == id)
        } else if let Some(a) = term.strip_prefix("from:") {
            let raw = String::from_utf8_lossy(&m.raw).to_ascii_lowercase();
            raw.lines().take_while(|l| !l.is_empty()).any(|l| l.starts_with("from:") && l.contains(&a.to_ascii_lowercase()))
        } else {
            true
        }
    })
}

impl MockState {
    fn next(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}{:06}", self.counter)
    }

    fn push_history(&mut self, mut h: History) -> String {
        self.next_history += 1;
        h.id = self.next_history.to_string();
        let id = h.id.clone();
        self.history.push(h);
        id
    }

    /// Gone for good, and told in the history as Gmail does.
    fn delete_message(&mut self, id: &str) {
        if self.messages.contains_key(id) {
            let r = self.msg_ref(id);
            self.messages.remove(id);
            self.push_history(History { messages: vec![r.clone()], messages_deleted: vec![HistoryMessage { message: r }], ..Default::default() });
        }
    }

    fn msg_ref(&self, id: &str) -> Message {
        let m = &self.messages[id];
        Message { id: m.id.clone(), thread_id: m.thread_id.clone(), label_ids: m.labels.iter().cloned().collect(), ..Default::default() }
    }

    /// Applies a label change, recording history for labels that actually changed.
    pub fn modify(&mut self, id: &str, add: &[String], remove: &[String]) -> bool {
        let Some(m) = self.messages.get_mut(id) else { return false };
        let added: Vec<String> = add.iter().filter(|l| m.labels.insert((*l).clone())).cloned().collect();
        let removed: Vec<String> = remove.iter().filter(|l| m.labels.remove(*l)).cloned().collect();
        let r = self.msg_ref(id);
        if !added.is_empty() {
            self.push_history(History {
                messages: vec![r.clone()],
                labels_added: vec![HistoryLabel { message: r.clone(), label_ids: added }],
                ..Default::default()
            });
        }
        if !removed.is_empty() {
            self.push_history(History {
                messages: vec![r.clone()],
                labels_removed: vec![HistoryLabel { message: r, label_ids: removed }],
                ..Default::default()
            });
        }
        true
    }

    /// Whether this call goes over the quota; one that does not is counted. The costs are
    /// written out here on purpose: a wrong entry in `pace::units_for` must show.
    fn charge(&mut self, method: &str, path: &str, format: Option<&str>) -> bool {
        let (Some(quota), Some(rest)) = (self.quota_per_min, path.strip_prefix("/gmail/v1/users/me/")) else { return false };
        let now = tokio::time::Instant::now();
        while self.spent.front().is_some_and(|(t, _)| now.duration_since(*t).as_secs() >= 60) {
            self.spent.pop_front();
        }
        let light = matches!(format, Some("metadata" | "minimal"));
        let cost = match rest.split('/').collect::<Vec<_>>()[..] {
            ["messages", _] | ["drafts", _] if method == "GET" => if light { 20 } else { 60 },
            ["threads", _] if method == "GET" => if light { 40 } else { 120 },
            ["messages", _, "attachments", _] | ["messages", _, "trash"] => 20,
            ["messages", "batchModify"] => 50,
            ["history"] => 2,
            ["profile"] => 1,
            ["drafts"] if method == "POST" => 10,
            _ => 5,
        };
        if self.spent.iter().map(|(_, u)| u).sum::<u32>() + cost > quota {
            return true;
        }
        self.spent.push_back((now, cost));
        false
    }

    /// Forget the answers set with `script` and `hang_up`.
    pub fn clear_scripts(&mut self) {
        self.scripted.clear();
    }

    pub fn insert_message(&mut self, m: MockMessage) {
        let id = m.id.clone();
        self.messages.insert(id.clone(), m);
        let r = self.msg_ref(&id);
        self.push_history(History { messages: vec![r.clone()], messages_added: vec![HistoryMessage { message: r }], ..Default::default() });
    }

    fn issue_access_token(&mut self) -> String {
        let t = self.next("ya29.mock-");
        self.access_tokens.insert(t.clone());
        t
    }
}

pub struct MockGmail {
    addr: SocketAddr,
    pub state: Arc<Mutex<MockState>>,
    /// The server's task, and whether it still answers.
    server: Mutex<Option<(JoinHandle<()>, Arc<AtomicBool>)>>,
}

impl MockGmail {
    /// Starts an empty mock (system labels only).
    pub async fn start_empty() -> Arc<Self> {
        let mut st = MockState { next_history: 1000, min_valid_history: 0, ..Default::default() };
        let labels: ListLabelsResponse = serde_json::from_str(fixtures::LABELS).expect("labels fixture");
        st.labels = labels.labels.into_iter().filter(|l| l.label_type.as_deref() == Some("system")).collect();
        Self::start_with(st).await
    }

    /// Starts a mock seeded with the fixture mailbox, labels and send-as list.
    pub async fn start() -> Arc<Self> {
        let mut st = MockState { next_history: 1000, ..Default::default() };
        let labels: ListLabelsResponse = serde_json::from_str(fixtures::LABELS).expect("labels fixture");
        st.labels = labels.labels;
        let sa: ListSendAsResponse = serde_json::from_str(fixtures::SEND_AS).expect("sendAs fixture");
        st.send_as = sa.send_as;
        #[derive(serde::Deserialize)]
        struct Mb {
            messages: Vec<Message>,
        }
        let mb: Mb = serde_json::from_str(fixtures::MAILBOX).expect("mailbox fixture");
        for m in mb.messages {
            let raw = decode(m.raw.as_deref().unwrap_or(""));
            st.messages.insert(
                m.id.clone(),
                MockMessage {
                    id: m.id,
                    thread_id: m.thread_id,
                    labels: m.label_ids.into_iter().collect(),
                    raw,
                    internal_date: m.internal_date.as_deref().and_then(|d| d.parse().ok()).unwrap_or(0),
                    snippet: m.snippet.unwrap_or_default(),
                },
            );
        }
        Self::start_with(st).await
    }

    async fn start_with(st: MockState) -> Arc<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let me = Arc::new(Self { addr, state: Arc::new(Mutex::new(st)), server: Mutex::new(None) });
        me.serve(listener);
        me
    }

    fn serve(&self, listener: TcpListener) {
        let state = self.state.clone();
        let up = Arc::new(AtomicBool::new(true));
        let answering = up.clone();
        let handle = tokio::spawn(async move {
            let mut conns = tokio::task::JoinSet::new();
            loop {
                let Ok((sock, _)) = listener.accept().await else { break };
                let (state, up) = (state.clone(), answering.clone());
                conns.spawn(async move {
                    let io = hyper_util::rt::TokioIo::new(sock);
                    let svc = hyper::service::service_fn(move |req| {
                        let (state, up) = (state.clone(), up.clone());
                        async move {
                            if !up.load(Ordering::SeqCst) {
                                return Err(std::io::Error::other("the mock is offline"));
                            }
                            let r = handle(state, req).await;
                            if r.extensions().get::<Stall>().is_some() {
                                std::future::pending::<()>().await;
                            }
                            match r.extensions().get::<HangUp>() {
                                Some(_) => Err(std::io::Error::other("the mock hangs up")),
                                None => Ok(r),
                            }
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        *self.server.lock().unwrap() = Some((handle, up));
    }

    /// Simulates the network going away: the port stops accepting and open connections drop.
    /// No request made after this is answered: the task may go on for a moment after it
    /// was told to stop, and a slow machine then got an answer from a mock that was offline.
    pub fn go_offline(&self) {
        self.stop_answering();
        if let Some((h, _)) = self.server.lock().unwrap().take() {
            h.abort();
        }
    }

    fn stop_answering(&self) {
        if let Some((_, up)) = self.server.lock().unwrap().as_ref() {
            up.store(false, Ordering::SeqCst);
        }
    }

    /// Brings the network back on the same port.
    pub async fn go_online(&self) {
        let mut tries = 0;
        let listener = loop {
            match TcpListener::bind(self.addr).await {
                Ok(l) => break l,
                Err(e) if tries < 50 => {
                    tries += 1;
                    let _ = e;
                    tokio::task::yield_now().await;
                }
                Err(e) => panic!("rebind mock: {e}"),
            }
        };
        self.serve(listener);
    }

    pub fn origin(&self) -> Url {
        Url::parse(&format!("http://{}", self.addr)).expect("url")
    }

    pub fn endpoints(&self) -> GoogleEndpoints {
        GoogleEndpoints::on_origin(&self.origin())
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut MockState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }

    pub fn register_client(&self, client_id: &str, secret: &str) {
        self.with(|s| {
            s.clients.insert(client_id.into(), secret.into());
        });
    }

    /// Makes every token request from this client fail with `error` (for example
    /// `deleted_client`).
    pub fn set_client_error(&self, client_id: &str, error: &str) {
        self.with(|s| {
            s.client_errors.insert(client_id.into(), error.into());
        });
    }

    /// Makes the authorization endpoint redirect back with `?error=<error>`.
    pub fn set_authorize_error(&self, error: Option<&str>) {
        self.with(|s| s.authorize_error = error.map(str::to_string));
    }

    pub fn set_refresh_token_expires_in(&self, v: Option<u64>) {
        self.with(|s| s.refresh_token_expires_in = v);
    }

    /// Issues a refresh token bound to `client_id`, as a completed consent would.
    pub fn issue_refresh_token(&self, client_id: &str) -> String {
        self.with(|s| {
            let rt = s.next("1//mock-rt-");
            s.refresh_tokens.insert(rt.clone(), client_id.into());
            rt
        })
    }

    /// The same with the calendar granted too.
    pub fn issue_calendar_token(&self, client_id: &str) -> String {
        let rt = self.issue_refresh_token(client_id);
        let scope = [&crate::oauth::BASE_SCOPES[..], &crate::oauth::CALENDAR_SCOPES[..]].concat().join(" ");
        self.with(|s| s.token_scopes.insert(rt.clone(), scope));
        rt
    }

    /// Whether `client_id` still has a live grant: Fini's entry on the Google account's
    /// third-party access page.
    pub fn has_grant(&self, client_id: &str) -> bool {
        self.with(|s| s.refresh_tokens.values().any(|c| c == client_id))
    }

    /// The user revokes Fini at myaccount.google.com: every token dies at once.
    pub fn revoke_grant(&self) {
        self.with(|s| {
            s.refresh_tokens.clear();
            s.access_tokens.clear();
        });
    }

    /// Answers the next `times` requests whose path contains `path_contains` with a status
    /// and body.
    pub fn script(&self, method: Option<&str>, path_contains: &str, status: u16, body: &str, retry_after_secs: Option<u64>, times: usize) {
        self.with(|s| {
            s.scripted.push_back(Scripted {
                method: method.map(str::to_string),
                path_contains: path_contains.into(),
                status,
                body: body.into(),
                retry_after_secs,
                remaining: times,
                hang_up: false,
                stall: false,
            })
        });
    }

    /// Closes the connection of the next `times` requests whose path contains
    /// `path_contains`, without an answer. The requests are logged.
    pub fn hang_up(&self, method: Option<&str>, path_contains: &str, times: usize) {
        self.script(method, path_contains, 200, "", None, times);
        self.with(|s| s.scripted.back_mut().expect("just scripted").hang_up = true);
    }

    /// Takes the next `times` requests whose path contains `path_contains` and
    /// never answers them. The requests are logged.
    pub fn stall(&self, method: Option<&str>, path_contains: &str, times: usize) {
        self.script(method, path_contains, 200, "", None, times);
        self.with(|s| s.scripted.back_mut().expect("just scripted").stall = true);
    }

    /// Delete a message for good, as from Trash on another device.
    pub fn external_delete(&self, id: &str) {
        self.with(|s| s.delete_message(id));
    }

    /// Gmail web adds a label to a message.
    pub fn external_modify(&self, id: &str, add: &[&str], remove: &[&str]) {
        let add: Vec<String> = add.iter().map(|s| s.to_string()).collect();
        let remove: Vec<String> = remove.iter().map(|s| s.to_string()).collect();
        self.with(|s| assert!(s.modify(id, &add, &remove), "no message {id}"));
    }

    /// Ages out every history id up to now: older `startHistoryId`s get `404`.
    pub fn expire_history(&self) {
        self.with(|s| {
            // Every id issued so far is now older than the retention window.
            s.next_history += 1;
            s.min_valid_history = s.next_history;
        });
    }

    /// Adds `n` synthetic INBOX messages; returns their ids.
    pub fn add_synthetic(&self, n: usize, msgid_domain: &str) -> Vec<String> {
        self.with(|s| {
            (0..n)
                .map(|i| {
                    let id = s.next("19d0");
                    let raw = format!(
                        "From: Sender {i} <s{i}@example.org>\r\nTo: pat@example.com\r\nSubject: Synthetic {i}\r\nMessage-ID: <syn-{i}@{msgid_domain}>\r\n\r\nBody {i}\r\n"
                    );
                    s.insert_message(MockMessage {
                        id: id.clone(),
                        thread_id: id.clone(),
                        labels: ["INBOX".to_string()].into_iter().collect(),
                        raw: raw.into_bytes(),
                        internal_date: 1_765_500_000_000 + i as i64,
                        snippet: format!("Body {i}"),
                    });
                    id
                })
                .collect()
        })
    }

    /// Adds `n` messages, newest first by id order, `inbox` of them in INBOX (the newest),
    /// dated one hour apart back from `newest_ms`; returns their ids, newest first.
    pub fn add_mailbox(&self, n: usize, inbox: usize, newest_ms: i64) -> Vec<String> {
        self.with(|s| {
            (0..n)
                .map(|i| {
                    let id = s.next("19f0");
                    let raw = format!(
                        "From: Sender {i} <s{i}@example.org>\r\nTo: pat@example.com\r\nSubject: Mail {i}\r\nMessage-ID: <mb-{i}@example.org>\r\n\r\nBody {i}\r\n"
                    );
                    let mut labels: BTreeSet<String> = BTreeSet::new();
                    if i < inbox {
                        labels.insert("INBOX".into());
                    }
                    s.insert_message(MockMessage {
                        id: id.clone(),
                        thread_id: id.clone(),
                        labels,
                        raw: raw.into_bytes(),
                        internal_date: newest_ms - i as i64 * 3_600_000,
                        snippet: format!("Body {i}"),
                    });
                    id
                })
                .collect()
        })
    }

    pub fn labels_of(&self, id: &str) -> BTreeSet<String> {
        self.with(|s| s.messages.get(id).map(|m| m.labels.clone()).unwrap_or_default())
    }

    /// Quota units charged in the last minute, with `quota_per_min` set.
    pub fn units_spent(&self) -> u32 {
        self.with(|s| s.spent.iter().map(|(_, u)| u).sum())
    }

    pub fn requests(&self) -> Vec<LoggedRequest> {
        self.with(|s| s.requests.clone())
    }

    pub fn count(&self, method: &str, path_suffix: &str) -> usize {
        self.with(|s| s.requests.iter().filter(|r| r.method == method && r.path.ends_with(path_suffix)).count())
    }

    pub fn count_prefix(&self, method: &str, path_contains: &str) -> usize {
        self.with(|s| s.requests.iter().filter(|r| r.method == method && r.path.contains(path_contains)).count())
    }

    pub fn clear_requests(&self) {
        self.with(|s| s.requests.clear());
    }
}

fn decode(s: &str) -> Vec<u8> {
    URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).or_else(|_| URL_SAFE.decode(s)).unwrap_or_default()
}

fn json(status: u16, body: impl Into<String>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=UTF-8")
        .body(Full::new(Bytes::from(body.into())))
        .expect("response")
}

fn ok<T: serde::Serialize>(v: &T) -> Response<Full<Bytes>> {
    json(200, serde_json::to_string(v).expect("json"))
}

fn headers_of(raw: &[u8]) -> Vec<Header> {
    let text = String::from_utf8_lossy(raw);
    let head = text.split("\r\n\r\n").next().unwrap_or("");
    let mut out: Vec<Header> = Vec::new();
    for line in head.split("\r\n") {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(last) = out.last_mut() {
                last.value.push_str(line.trim_start());
            }
        } else if let Some((n, v)) = line.split_once(':') {
            out.push(Header { name: n.trim().into(), value: v.trim().into() });
        }
    }
    out
}

async fn handle(state: Arc<Mutex<MockState>>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let host = req.headers().get("host").and_then(|h| h.to_str().ok()).unwrap_or("").to_string();
    let auth = req.headers().get("authorization").and_then(|h| h.to_str().ok()).unwrap_or("").to_string();
    let body = req.into_body().collect().await.map(|b| b.to_bytes()).unwrap_or_default();
    let q: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    let q_multi: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();

    let mut s = state.lock().unwrap();
    let over = s.charge(&method, &path, q.get("format").map(String::as_str));
    s.requests.push(LoggedRequest {
        method: method.clone(),
        path: path.clone(),
        query: query.clone(),
        host,
        at: tokio::time::Instant::now(),
        client_id: form.get("client_id").cloned(),
        body: String::from_utf8_lossy(&body).into_owned(),
    });

    if over {
        return json(429, fixtures::ERROR_429);
    }

    // Scripted responses first.
    if let Some(i) = s
        .scripted
        .iter()
        .position(|x| path.contains(&x.path_contains) && x.method.as_deref().is_none_or(|m| m == method))
    {
        let sc = s.scripted[i].clone();
        s.scripted[i].remaining -= 1;
        if s.scripted[i].remaining == 0 {
            s.scripted.remove(i);
        }
        let mut r = json(sc.status, sc.body);
        if sc.hang_up {
            r.extensions_mut().insert(HangUp);
        }
        if sc.stall {
            r.extensions_mut().insert(Stall);
        }
        if let Some(ra) = sc.retry_after_secs {
            r.headers_mut().insert("retry-after", ra.to_string().parse().expect("hv"));
        }
        return r;
    }

    if path == "/o/oauth2/v2/auth" && method == "GET" {
        let redirect = q.get("redirect_uri").cloned().unwrap_or_default();
        let st = q.get("state").cloned().unwrap_or_default();
        let target = if let Some(e) = s.authorize_error.clone() {
            format!("{redirect}/?error={e}&state={st}")
        } else if !s.clients.contains_key(q.get("client_id").map(String::as_str).unwrap_or("")) {
            return json(401, fixtures::token_error("invalid_client"));
        } else {
            let code = s.next("4/mock-code-");
            let ac = AuthCode {
                client_id: q.get("client_id").cloned().unwrap_or_default(),
                challenge: q.get("code_challenge").cloned().unwrap_or_default(),
                redirect_uri: redirect.clone(),
                scope: q.get("scope").cloned().unwrap_or_default(),
            };
            s.codes.insert(code.clone(), ac);
            format!("{redirect}/?code={code}&state={st}")
        };
        return Response::builder().status(302).header("location", target).body(Full::new(Bytes::new())).expect("302");
    }

    // Google's revoke endpoint (REQ-SEC-28): revoking a refresh token (or an access token)
    // ends the whole grant, so every token of that client dies.
    if path == "/revoke" && method == "POST" {
        let token = form.get("token").cloned().unwrap_or_default();
        let client = s.refresh_tokens.get(&token).cloned();
        if client.is_none() && !s.access_tokens.contains(&token) {
            return json(400, "{\"error\":\"invalid_token\",\"error_description\":\"Token expired or revoked\"}");
        }
        if let Some(c) = client {
            s.refresh_tokens.retain(|_, v| *v != c);
        }
        s.access_tokens.clear();
        return json(200, "{}");
    }

    if path == "/token" && method == "POST" {
        let client_id = form.get("client_id").cloned().unwrap_or_default();
        if let Some(e) = s.client_errors.get(&client_id).cloned() {
            return json(if e == "deleted_client" { 401 } else { 400 }, fixtures::token_error(&e));
        }
        match s.clients.get(&client_id) {
            Some(sec) if Some(sec) == form.get("client_secret") => {}
            _ => return json(401, fixtures::token_error("invalid_client")),
        }
        let expires = s.refresh_token_expires_in;
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => {
                let Some(ac) = form.get("code").and_then(|c| s.codes.remove(c)) else {
                    return json(400, fixtures::token_error("invalid_grant"));
                };
                let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                if ac.client_id != client_id
                    || ac.challenge != challenge
                    || form.get("redirect_uri") != Some(&ac.redirect_uri)
                {
                    return json(400, fixtures::token_error("invalid_grant"));
                }
                let rt = s.next("1//mock-rt-");
                s.refresh_tokens.insert(rt.clone(), client_id);
                let at = s.issue_access_token();
                // Google returns one when `openid` was asked for, naming the account when `email` was.
                let asked = |x: &str| ac.scope.split_whitespace().any(|s| s == x);
                let id_token = s.consent_email.as_ref().filter(|_| asked("openid") && asked("email")).map(|e| format!("h.{}.s", URL_SAFE_NO_PAD.encode(serde_json::json!({ "email": e }).to_string())));
                let scope = s.consent_scope.clone().unwrap_or(ac.scope);
                s.token_scopes.insert(rt.clone(), scope.clone());
                s.token_scopes.insert(at.clone(), scope.clone());
                return ok(&TokenResponse {
                    access_token: at,
                    expires_in: 3599,
                    refresh_token: Some(rt),
                    scope: Some(scope),
                    token_type: Some("Bearer".into()),
                    id_token,
                    refresh_token_expires_in: expires,
                });
            }
            Some("refresh_token") => {
                let rt = form.get("refresh_token").cloned().unwrap_or_default();
                if s.refresh_tokens.get(&rt) != Some(&client_id) {
                    return json(400, fixtures::token_error("invalid_grant"));
                }
                let at = s.issue_access_token();
                let scope = s.token_scopes.get(&rt).cloned().unwrap_or_else(|| crate::oauth::BASE_SCOPES.join(" "));
                s.token_scopes.insert(at.clone(), scope.clone());
                return ok(&TokenResponse {
                    access_token: at,
                    expires_in: 3599,
                    refresh_token: None,
                    scope: Some(scope),
                    token_type: Some("Bearer".into()),
                    id_token: None,
                    refresh_token_expires_in: expires,
                });
            }
            _ => return json(400, "{\"error\":\"unsupported_grant_type\"}"),
        }
    }

    // The user's own calendars, and one a colleague shares.
    if path == "/calendar/v3/users/me/calendarList" {
        let token = auth.strip_prefix("Bearer ").unwrap_or("");
        if !s.token_scopes.get(token).is_some_and(|sc| crate::oauth::has_scope(sc, crate::oauth::CALENDAR_SCOPES[1])) {
            return json(403, r#"{"error":{"code":403,"message":"Request had insufficient authentication scopes.","errors":[{"reason":"insufficientPermissions"}]}}"#);
        }
        let all = s.calendar_list.clone().unwrap_or_else(|| vec![serde_json::json!({"id": "primary", "primary": true, "selected": true, "accessRole": "owner"}), serde_json::json!({"id": "colleague@example.com", "accessRole": "reader"})]);
        return ok(&calendar_page(all, s.calendar_page, &q));
    }

    if let Some((calendar, rest)) = path.strip_prefix("/calendar/v3/calendars/").and_then(|p| p.split_once("/events")) {
        let calendar = calendar.replace("%23", "#").replace("%40", "@");
        let token = auth.strip_prefix("Bearer ").unwrap_or("");
        if !s.access_tokens.contains(token) {
            return json(401, fixtures::ERROR_401);
        }
        if !s.token_scopes.get(token).is_some_and(|sc| crate::oauth::has_scope(sc, crate::oauth::CALENDAR_EVENTS)) {
            return json(403, r#"{"error":{"code":403,"message":"Request had insufficient authentication scopes.","errors":[{"reason":"insufficientPermissions"}]}}"#);
        }
        let sent: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        return match (method.as_str(), rest) {
            ("GET", "") => {
                let Some(held) = (if calendar == "primary" { Some(&s.events) } else { s.other_events.get(&calendar) }) else { return json(404, fixtures::ERROR_404) };
                let items: Vec<_> = held.iter().filter(|e| q.get("iCalUID").is_none_or(|u| e["iCalUID"] == u.as_str()) && in_range(e, &q)).map(calendar_view).collect();
                let page = calendar_page(items, s.calendar_page, &q);
                ok(&q.get("fields").map_or(page.clone(), |f| partial(&page, &mut f.chars().peekable())))
            }
            ("GET", id) => {
                let held = if calendar == "primary" { Some(&s.events) } else { s.other_events.get(&calendar) };
                match held.into_iter().flatten().find(|e| e["id"] == id.trim_start_matches('/')) {
                    Some(e) => ok(&calendar_view(e)),
                    None => json(404, fixtures::ERROR_404),
                }
            }
            _ if calendar != "primary" => json(403, fixtures::ERROR_404),
            ("POST", "/import") => {
                let mut e = sent;
                e["id"] = s.next("imported").into();
                // Google marks the calendar owner's own row.
                e["attendees"][0]["self"] = true.into();
                s.events.push(e.clone());
                ok(&e)
            }
            ("PATCH", id) => {
                let Some(e) = s.events.iter_mut().find(|e| e["id"] == id.trim_start_matches('/')) else { return json(404, fixtures::ERROR_404) };
                // With `attendeesOmitted` only the rows given change; without it the array is replaced.
                if sent["attendeesOmitted"] == true {
                    for given in sent["attendees"].as_array().into_iter().flatten() {
                        for row in e["attendees"].as_array_mut().into_iter().flatten().filter(|r| r["email"] == given["email"]) {
                            row["responseStatus"] = given["responseStatus"].clone();
                        }
                    }
                } else {
                    e["attendees"] = sent["attendees"].clone();
                }
                ok(&calendar_view(e))
            }
            _ => json(404, fixtures::ERROR_404),
        };
    }

    let Some(rest) = path.strip_prefix("/gmail/v1/users/me/") else {
        return json(404, fixtures::ERROR_404);
    };
    let token = auth.strip_prefix("Bearer ").unwrap_or("");
    if !s.access_tokens.contains(token) {
        return json(401, fixtures::ERROR_401);
    }
    let parts: Vec<&str> = rest.split('/').collect();
    let jbody = || serde_json::from_slice::<serde_json::Value>(&body).unwrap_or(serde_json::Value::Null);

    match (method.as_str(), parts.as_slice()) {
        ("GET", ["profile"]) => ok(&Profile {
            email_address: "pat@example.com".into(),
            messages_total: Some(s.messages.len() as i64),
            threads_total: None,
            history_id: s.next_history.to_string(),
        }),
        ("GET", ["labels"]) => ok(&ListLabelsResponse { labels: s.labels.clone() }),
        ("POST", ["labels"]) => {
            let mut l: Label = serde_json::from_slice(&body).expect("label body");
            // Gmail compares label names ignoring case: `fini/done` and `Fini/Done` conflict.
            if s.labels.iter().any(|x| x.name.eq_ignore_ascii_case(&l.name)) {
                return json(409, LABEL_CONFLICT);
            }
            l.id = s.next("Label_");
            l.label_type = Some("user".into());
            s.labels.push(l.clone());
            ok(&l)
        }
        ("PATCH", ["labels", id]) => {
            let patch: serde_json::Value = serde_json::from_slice(&body).expect("label patch body");
            let Some(i) = s.labels.iter().position(|l| l.id == *id) else { return json(404, fixtures::ERROR_404) };
            if let Some(name) = patch.get("name").and_then(|n| n.as_str()) {
                if s.labels.iter().any(|x| x.id != *id && x.name.eq_ignore_ascii_case(name)) {
                    return json(409, LABEL_CONFLICT);
                }
                s.labels[i].name = name.to_string();
            }
            if let Some(v) = patch.get("messageListVisibility").and_then(|v| v.as_str()) {
                s.labels[i].message_list_visibility = Some(v.to_string());
            }
            if let Some(v) = patch.get("labelListVisibility").and_then(|v| v.as_str()) {
                s.labels[i].label_list_visibility = Some(v.to_string());
            }
            ok(&s.labels[i].clone())
        }
        ("GET", ["messages"]) => {
            let label = q.get("labelIds").cloned();
            if label.is_some() && label == s.label_list_fails {
                return json(500, "{}");
            }
            let max: usize = q.get("maxResults").and_then(|v| v.parse().ok()).unwrap_or(100);
            let start: usize = q.get("pageToken").and_then(|v| v.parse().ok()).unwrap_or(0);
            let mut all: Vec<&MockMessage> = s
                .messages
                .values()
                .filter(|m| q.get("includeSpamTrash").is_some_and(|v| v == "true") || !m.labels.contains("TRASH") && !m.labels.contains("SPAM"))
                .filter(|m| !s.unlisted.contains(&m.id))
                .filter(|m| label.as_ref().is_none_or(|l| m.labels.contains(l)))
                .filter(|m| q.get("q").is_none_or(|query| matches_query(m, query, s.now_ms)))
                .collect();
            all.sort_by(|a, b| b.internal_date.cmp(&a.internal_date).then(b.id.cmp(&a.id)));
            let page: Vec<MessageIdRef> =
                all.iter().skip(start).take(max).map(|m| MessageIdRef { id: m.id.clone(), thread_id: m.thread_id.clone() }).collect();
            let next = (start + max < all.len()).then(|| (start + max).to_string());
            ok(&ListMessagesResponse { messages: page, next_page_token: next, result_size_estimate: Some(all.len() as u32) })
        }
        ("POST", ["messages"]) => {
            let m: Message = serde_json::from_slice(&body).expect("insert body");
            let id = s.next("19e0");
            let raw = decode(m.raw.as_deref().unwrap_or(""));
            let internal_date = 1_765_600_000_000 + s.counter as i64;
            s.insert_message(MockMessage {
                id: id.clone(),
                thread_id: id.clone(),
                labels: m.label_ids.into_iter().collect(),
                raw,
                internal_date,
                snippet: String::new(),
            });
            ok(&s.msg_ref(&id))
        }
        ("POST", ["messages", "batchModify"]) => {
            let r: BatchModifyRequest = serde_json::from_slice(&body).expect("batchModify body");
            if r.ids.len() > 1000 {
                return json(400, r#"{"error":{"code":400,"message":"Too many ids","errors":[{"reason":"invalidArgument"}],"status":"INVALID_ARGUMENT"}}"#);
            }
            for id in &r.ids {
                s.modify(id, &r.add_label_ids, &r.remove_label_ids);
            }
            json(204, "")
        }
        ("POST", ["messages", id, "trash"]) => {
            let id = id.to_string();
            if !s.modify(&id, &["TRASH".into()], &["INBOX".into()]) {
                return json(404, fixtures::ERROR_404);
            }
            ok(&s.msg_ref(&id))
        }
        ("POST", ["messages", id, "untrash"]) => {
            let id = id.to_string();
            if !s.modify(&id, &[], &["TRASH".into()]) {
                return json(404, fixtures::ERROR_404);
            }
            ok(&s.msg_ref(&id))
        }
        ("GET", ["messages", id]) => {
            let Some(m) = s.messages.get(*id).cloned() else { return json(404, fixtures::ERROR_404) };
            let mut out = Message {
                id: m.id.clone(),
                thread_id: m.thread_id.clone(),
                label_ids: m.labels.iter().cloned().collect(),
                snippet: Some(m.snippet.clone()),
                history_id: Some(s.next_history.to_string()),
                internal_date: Some(m.internal_date.to_string()),
                size_estimate: Some(m.raw.len() as u64),
                ..Default::default()
            };
            match q.get("format").map(String::as_str) {
                Some("raw") => out.raw = Some(URL_SAFE_NO_PAD.encode(&m.raw)),
                _ => {
                    let wanted: Vec<String> =
                        q_multi.iter().filter(|(k, _)| k == "metadataHeaders").map(|(_, v)| v.to_ascii_lowercase()).collect();
                    let hs = headers_of(&m.raw)
                        .into_iter()
                        .filter(|h| wanted.is_empty() || wanted.contains(&h.name.to_ascii_lowercase()))
                        .collect();
                    out.payload = Some(MessagePart { mime_type: Some("text/plain".into()), headers: hs, ..Default::default() })
                }
            }
            ok(&out)
        }
        ("GET", ["history"]) => {
            let start: u64 = q.get("startHistoryId").and_then(|v| v.parse().ok()).unwrap_or(0);
            if start < s.min_valid_history {
                return json(404, fixtures::ERROR_404);
            }
            let offset: usize = q.get("pageToken").and_then(|v| v.parse().ok()).unwrap_or(0);
            let all: Vec<History> =
                s.history.iter().filter(|h| h.id.parse::<u64>().unwrap_or(0) > start).cloned().collect();
            const PAGE: usize = 100;
            let page: Vec<History> = all.iter().skip(offset).take(PAGE).cloned().collect();
            let next = (offset + PAGE < all.len()).then(|| (offset + PAGE).to_string());
            ok(&ListHistoryResponse { history: page, next_page_token: next, history_id: s.next_history.to_string() })
        }
        ("GET", ["drafts"]) => {
            let drafts = s
                .drafts
                .iter()
                .filter(|_| !s.drafts_list_lags)
                .map(|(d, mid)| Draft { id: d.clone(), message: s.msg_ref(mid) })
                .collect();
            ok(&ListDraftsResponse { drafts, next_page_token: None })
        }
        ("POST", ["drafts"]) | ("PUT", ["drafts", _]) => {
            let d: Draft = serde_json::from_value(jbody()).expect("draft body");
            if !d.message.thread_id.is_empty() && !s.messages.values().any(|m| m.thread_id == d.message.thread_id) {
                return json(404, fixtures::ERROR_404);
            }
            let raw = decode(d.message.raw.as_deref().unwrap_or(""));
            let draft_id = if let ["drafts", id] = parts.as_slice() {
                if !s.drafts.contains_key(*id) {
                    return json(404, fixtures::ERROR_404);
                }
                id.to_string()
            } else {
                s.next("r-")
            };
            if let Some(old) = s.drafts.get(&draft_id).cloned() {
                s.delete_message(&old);
            }
            let mid = s.next("19f0");
            let thread = if d.message.thread_id.is_empty() { mid.clone() } else { d.message.thread_id.clone() };
            s.insert_message(MockMessage {
                id: mid.clone(),
                thread_id: thread,
                labels: ["DRAFT".to_string()].into_iter().collect(),
                raw,
                internal_date: 1_765_700_000_000,
                snippet: String::new(),
            });
            s.drafts.insert(draft_id.clone(), mid.clone());
            ok(&Draft { id: draft_id, message: s.msg_ref(&mid) })
        }
        ("GET", ["drafts", id]) => match s.drafts.get(*id) {
            Some(mid) => {
                let mut message = s.msg_ref(mid);
                if q.get("format").map(String::as_str) == Some("raw") {
                    message.raw = Some(URL_SAFE_NO_PAD.encode(&s.messages[mid].raw));
                }
                ok(&Draft { id: id.to_string(), message })
            }
            None => json(404, fixtures::ERROR_404),
        },
        ("DELETE", ["drafts", id]) => match s.drafts.remove(*id) {
            Some(mid) => {
                s.delete_message(&mid);
                json(204, "")
            }
            None => json(404, fixtures::ERROR_404),
        },
        ("GET", ["settings", "sendAs"]) => ok(&ListSendAsResponse { send_as: s.send_as.clone() }),
        _ => json(404, fixtures::ERROR_404),
    }
}

/// The raw bytes the mock holds for a message.
/// Gmail's answer to a label name that exists, ignoring case.
const LABEL_CONFLICT: &str = r#"{"error":{"code":409,"message":"Label name exists or conflicts","errors":[{"reason":"conflict"}],"status":"ABORTED"}}"#;

pub fn raw_of(mock: &MockGmail, id: &str) -> Option<Vec<u8>> {
    mock.with(|s| s.messages.get(id).map(|m| m.raw.clone()))
}

/// Status code helper for tests.
pub fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).expect("status")
}

/// An event as Google sends it: with `attendeesOmitted` on it (a long guest
/// list, or one the organiser hides) only the asker's own row is there.
fn calendar_view(e: &serde_json::Value) -> serde_json::Value {
    let mut e = e.clone();
    if e["attendeesOmitted"] == true {
        if let Some(rows) = e["attendees"].as_array_mut() {
            rows.retain(|r| r["self"] == true);
        }
    }
    e
}

/// The parts of `v` that a `fields` parameter names: `a,b(c,d)`.
fn partial(v: &serde_json::Value, mask: &mut std::iter::Peekable<std::str::Chars>) -> serde_json::Value {
    let mut out = serde_json::json!({});
    loop {
        let mut name = String::new();
        while let Some(c) = mask.next_if(|c| !",()".contains(*c)) {
            name.push(c);
        }
        let got = match (mask.next_if_eq(&'('), &v[&name]) {
            (None, got) => got.clone(),
            (Some(_), serde_json::Value::Array(all)) => {
                let inner = mask.clone();
                partial(&serde_json::Value::Null, mask);
                all.iter().map(|x| partial(x, &mut inner.clone())).collect()
            }
            (Some(_), one) => match partial(one, mask) {
                _ if one.is_null() => one.clone(),
                got => got,
            },
        };
        if !got.is_null() {
            out[&name] = got;
        }
        if mask.next() != Some(',') {
            return out;
        }
    }
}

/// Whether an event overlaps `timeMin..timeMax`; a day counts in UTC.
fn in_range(e: &serde_json::Value, q: &HashMap<String, String>) -> bool {
    let at = |k: &str| match e[k]["date"].as_str() {
        Some(d) => crate::calendar::rfc3339_ms(&format!("{d}T00:00:00Z")),
        None => e[k]["dateTime"].as_str().and_then(crate::calendar::rfc3339_ms),
    };
    let bound = |k: &str| q.get(k).and_then(|t| crate::calendar::rfc3339_ms(t));
    bound("timeMin").is_none_or(|min| at("end").is_some_and(|t| t > min)) && bound("timeMax").is_none_or(|max| at("start").is_some_and(|t| t < max))
}

fn calendar_page(all: Vec<serde_json::Value>, size: Option<usize>, q: &HashMap<String, String>) -> serde_json::Value {
    let from = q.get("pageToken").and_then(|t| t.parse::<usize>().ok()).unwrap_or(0);
    let size = size.unwrap_or(all.len().max(1));
    let mut page = serde_json::json!({ "items": all.iter().skip(from).take(size).collect::<Vec<_>>() });
    if from + size < all.len() {
        page["nextPageToken"] = (from + size).to_string().into();
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Offline holds from the moment it is asked for, whenever the server's task ends:
    /// here it never does.
    #[tokio::test]
    async fn an_offline_mock_answers_nothing_even_while_its_task_still_runs() {
        let mock = MockGmail::start_empty().await;
        let client = reqwest::Client::new();
        let url = mock.origin();
        assert!(client.get(url.clone()).send().await.is_ok());
        let seen = mock.requests().len();
        mock.stop_answering();
        assert!(client.get(url.clone()).send().await.is_err(), "on the open connection");
        assert!(reqwest::Client::new().get(url.clone()).send().await.is_err(), "on a new one");
        assert_eq!(mock.requests().len(), seen);
        mock.go_offline();
        mock.go_online().await;
        assert!(client.get(url).send().await.is_ok());
    }
}
