//! A mock Gmail send endpoint on 127.0.0.1:0 for tests (no network, no real accounts).

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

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
    server: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
}

impl MockGmail {
    pub fn start() -> Self {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").expect("bind mock"));
        let url = format!("http://{}", server.server_addr().to_ip().expect("ip addr"));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let fail_status: Arc<Mutex<Option<u16>>> = Arc::new(Mutex::new(None));
        let drop_reply = Arc::new(Mutex::new(false));
        let stall_reply = Arc::new(Mutex::new(false));
        let stalling = stall_reply.clone();
        let gone_threads: Arc<Mutex<Vec<(String, u16)>>> = Arc::default();
        let (s, rec, fail, dropping, gone) = (server.clone(), sent.clone(), fail_status.clone(), drop_reply.clone(), gone_threads.clone());
        let thread = std::thread::spawn(move || {
            let mut unanswered = vec![];
            for mut req in s.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let auth = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.to_string())
                    .unwrap_or_default();
                let path = req.url().to_string();
                if let Some(code) = *fail.lock().unwrap() {
                    let r = tiny_http::Response::from_string(r#"{"error":{"message":"mock failure"}}"#)
                        .with_status_code(code);
                    let _ = req.respond(r);
                    continue;
                }
                let ok_path = path == "/gmail/v1/users/me/messages/send" || path == "/gmail/v1/users/me/drafts/send";
                if !ok_path || !auth.starts_with("Bearer ") {
                    let _ = req.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                    continue;
                }
                let json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let refused = gone.lock().unwrap().iter().find(|(t, _)| json["threadId"] == t.as_str()).map(|(_, status)| *status);
                if let Some(status) = refused {
                    let _ = req.respond(tiny_http::Response::from_string(r#"{"error":{"message":"Requested entity was not found."}}"#).with_status_code(status));
                    continue;
                }
                let n = {
                    let mut v = rec.lock().unwrap();
                    v.push(RecordedSend { path, authorization: auth, body: json.clone() });
                    v.len()
                };
                if *stalling.lock().unwrap() {
                    unanswered.push(req);
                    continue;
                }
                if *dropping.lock().unwrap() {
                    // Bytes that are no HTTP answer: the client's request
                    // fails at once, as when the connection breaks.
                    let mut out = req.into_writer();
                    let _ = out.write_all(b"\0\r\n\r\n");
                    let _ = out.flush();
                    continue;
                }
                let thread = json["threadId"].as_str().map(str::to_string).unwrap_or(format!("t-{n}"));
                let resp = serde_json::json!({ "id": format!("m-{n}"), "threadId": thread, "labelIds": ["SENT"] });
                let _ = req.respond(
                    tiny_http::Response::from_string(resp.to_string()).with_header(
                        "Content-Type: application/json".parse::<tiny_http::Header>().unwrap(),
                    ),
                );
            }
        });
        MockGmail { url, sent, fail_status, gone_threads, drop_reply, stall_reply, server, thread: Some(thread) }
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
        self.server.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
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
