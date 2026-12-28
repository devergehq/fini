//! A mock Gmail send endpoint on 127.0.0.1:0 for tests (no network, no real accounts).

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use fini_core::send::BoxFuture;
use fini_core::{AccessToken, AccountId, SendError};

use crate::AccessTokenSource;

#[derive(Clone, Debug)]
pub struct RecordedSend {
    pub path: String,
    pub authorization: String,
    pub body: serde_json::Value,
}

/// Serves `messages.send` and `drafts.send`. `fail_status` makes every request answer that
/// status instead (e.g. 401 for a revoked token).
///
/// Every mock in a test process is a path on one server: a `tiny_http` server starts four
/// threads that outlive it by five seconds, so a server for each of hundreds of short
/// tests used up the threads a small machine allows.
pub struct MockGmail {
    pub url: String,
    pub sent: Arc<Mutex<Vec<RecordedSend>>>,
    pub fail_status: Arc<Mutex<Option<u16>>>,
    /// Conversations the account no longer has: a send into one is refused
    /// with this status.
    pub gone_threads: Arc<Mutex<Vec<(String, u16)>>>,
    /// Accept the message, then break the connection instead of answering.
    pub drop_reply: Arc<Mutex<bool>>,
    /// Accept the message, then keep the connection open and say nothing.
    pub stall_reply: Arc<Mutex<bool>>,
    id: String,
}

/// What the server knows of one mock.
struct Served {
    sent: Arc<Mutex<Vec<RecordedSend>>>,
    fail_status: Arc<Mutex<Option<u16>>>,
    gone_threads: Arc<Mutex<Vec<(String, u16)>>>,
    drop_reply: Arc<Mutex<bool>>,
    stall_reply: Arc<Mutex<bool>>,
    /// Held open until the mock goes.
    unanswered: Mutex<Vec<tiny_http::Request>>,
}

/// The mocks there are now, by the first part of their path.
static MOCKS: Mutex<BTreeMap<String, Arc<Served>>> = Mutex::new(BTreeMap::new());

/// A test that failed with a lock held does not take the other tests' mocks with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The address of the one server, started by the first mock.
fn server() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock");
        let url = format!("http://{}", server.server_addr().to_ip().expect("ip addr"));
        std::thread::spawn(move || {
            for req in server.incoming_requests() {
                let (id, path) = req.url().trim_start_matches('/').split_once('/').unwrap_or_default();
                let (path, mock) = (format!("/{path}"), lock(&MOCKS).get(id).cloned());
                match mock {
                    Some(mock) => mock.answer(req, path),
                    None => drop(req.respond(tiny_http::Response::from_string("{}").with_status_code(404))),
                }
            }
        });
        url
    })
}

impl Served {
    fn answer(&self, mut req: tiny_http::Request, path: String) {
        let mut body = String::new();
        let _ = req.as_reader().read_to_string(&mut body);
        let auth = req
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .map(|h| h.value.to_string())
            .unwrap_or_default();
        if let Some(code) = *lock(&self.fail_status) {
            let r = tiny_http::Response::from_string(r#"{"error":{"message":"mock failure"}}"#)
                .with_status_code(code);
            let _ = req.respond(r);
            return;
        }
        let ok_path = path == "/gmail/v1/users/me/messages/send" || path == "/gmail/v1/users/me/drafts/send";
        if !ok_path || !auth.starts_with("Bearer ") {
            let _ = req.respond(tiny_http::Response::from_string("{}").with_status_code(404));
            return;
        }
        let json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        let refused = lock(&self.gone_threads).iter().find(|(t, _)| json["threadId"] == t.as_str()).map(|(_, status)| *status);
        if let Some(status) = refused {
            let _ = req.respond(tiny_http::Response::from_string(r#"{"error":{"message":"Requested entity was not found."}}"#).with_status_code(status));
            return;
        }
        let n = {
            let mut v = lock(&self.sent);
            v.push(RecordedSend { path, authorization: auth, body: json.clone() });
            v.len()
        };
        if *lock(&self.stall_reply) {
            lock(&self.unanswered).push(req);
            return;
        }
        if *lock(&self.drop_reply) {
            // Bytes that are no HTTP answer: the client's request
            // fails at once, as when the connection breaks.
            let mut out = req.into_writer();
            let _ = out.write_all(b"\0\r\n\r\n");
            let _ = out.flush();
            return;
        }
        let thread = json["threadId"].as_str().map(str::to_string).unwrap_or(format!("t-{n}"));
        let resp = serde_json::json!({ "id": format!("m-{n}"), "threadId": thread, "labelIds": ["SENT"] });
        let _ = req.respond(
            tiny_http::Response::from_string(resp.to_string()).with_header(
                "Content-Type: application/json".parse::<tiny_http::Header>().unwrap(),
            ),
        );
    }
}

impl MockGmail {
    pub fn start() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        let m = MockGmail {
            url: format!("{}/{id}", server()),
            sent: Arc::default(),
            fail_status: Arc::default(),
            gone_threads: Arc::default(),
            drop_reply: Arc::default(),
            stall_reply: Arc::default(),
            id,
        };
        let served = Served {
            sent: m.sent.clone(),
            fail_status: m.fail_status.clone(),
            gone_threads: m.gone_threads.clone(),
            drop_reply: m.drop_reply.clone(),
            stall_reply: m.stall_reply.clone(),
            unanswered: Mutex::default(),
        };
        lock(&MOCKS).insert(m.id.clone(), Arc::new(served));
        m
    }

    /// Messages in the mock account's Sent, in order.
    pub fn sent(&self) -> Vec<RecordedSend> {
        self.sent.lock().unwrap().clone()
    }

    /// The decoded RFC 5322 bytes of each `messages.send` request.
    pub fn sent_raw(&self) -> Vec<Vec<u8>> {
        use base64::Engine;
        self.sent()
            .iter()
            .filter_map(|r| r.body["raw"].as_str().map(str::to_string))
            .map(|raw| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(raw).unwrap())
            .collect()
    }
}

impl Drop for MockGmail {
    fn drop(&mut self) {
        let gone = lock(&MOCKS).remove(&self.id);
        drop(gone);
    }
}

/// A token source returning a fixed fake token.
pub struct StaticTokens(pub &'static str);

impl AccessTokenSource for StaticTokens {
    fn access_token<'a>(&'a self, _account: &'a AccountId) -> BoxFuture<'a, Result<AccessToken, SendError>> {
        let t = AccessToken::new(self.0, i64::MAX);
        Box::pin(async move { Ok(t) })
    }
}

/// A base URL nothing listens on: every request fails at connect, like being offline.
pub fn offline_url() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    format!("http://{addr}")
}
