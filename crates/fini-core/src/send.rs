//! The send seam (15 D5, decisions D32, D119; 14 REQ-PLT-24).
//!
//! [`SendProvider`] is declared here and implemented **only** in
//! fini-send. Every method takes `&HumanCaller`, and so does the
//! [`send`] entry point, so only code holding the process's one
//! `HumanCaller` (fini-app; fini-sendd for human-scheduled sends) can
//! send. fini-core itself never depends on fini-send.

use crate::caller::HumanCaller;
use crate::ids::{AccountId, DraftId, MessageId, ThreadId};
use std::future::Future;
use std::pin::Pin;

/// A boxed, `Send` future (std only; fini-core has no async runtime).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A fully built message ready to send.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutgoingMessage {
    pub account: AccountId,
    /// The provider draft being sent, if any (Gmail `drafts.send`).
    pub draft: Option<DraftId>,
    /// Thread to send into, if a reply.
    pub thread: Option<ThreadId>,
    /// RFC 5322 bytes.
    pub rfc822: Vec<u8>,
}

/// The provider's acknowledgement.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SendReceipt {
    pub message: MessageId,
    pub thread: ThreadId,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SendError {
    /// Not sent; retry later (no network, rate limit).
    Transient(String),
    /// The request went out and no usable answer came back: the provider may
    /// have the message. Look for it in Sent before another try (REQ-CMP-31).
    Unconfirmed(String),
    /// The provider refused (4xx); surfaced to the user.
    Rejected(String),
    /// The account needs re-authentication.
    AuthExpired,
    /// The message has a provider draft and the provider says that draft is
    /// no more. Nothing was sent; a person decides (REQ-CMP-54).
    DraftGone,
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Transient(m) => write!(f, "send failed, will retry: {m}"),
            SendError::Unconfirmed(m) => write!(f, "not sure it was sent: {m}"),
            SendError::Rejected(m) => write!(f, "send rejected: {m}"),
            SendError::AuthExpired => f.write_str("send failed: sign in again"),
            SendError::DraftGone => f.write_str("not sent: its draft is no longer there"),
        }
    }
}
impl std::error::Error for SendError {}

/// Sending mail. Implemented only in fini-send (REQ-PLT-24).
pub trait SendProvider: Send + Sync {
    fn send<'a>(&'a self, caller: &'a HumanCaller, msg: OutgoingMessage) -> BoxFuture<'a, Result<SendReceipt, SendError>>;
}

/// The core send action (`core::send` in 15 REQ-SEC-20 and 08 REQ-AGT-10).
pub fn send<'a>(
    caller: &'a HumanCaller,
    provider: &'a dyn SendProvider,
    msg: OutgoingMessage,
) -> BoxFuture<'a, Result<SendReceipt, SendError>> {
    provider.send(caller, msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::task::{Context, Poll, Wake, Waker};

    struct Recorder(Mutex<Vec<OutgoingMessage>>);
    impl SendProvider for Recorder {
        fn send<'a>(&'a self, _c: &'a HumanCaller, msg: OutgoingMessage) -> BoxFuture<'a, Result<SendReceipt, SendError>> {
            self.0.lock().unwrap().push(msg);
            Box::pin(async { Ok(SendReceipt { message: "m1".into(), thread: "t1".into() }) })
        }
    }

    struct Noop;
    impl Wake for Noop {
        fn wake(self: std::sync::Arc<Self>) {}
    }

    #[test]
    fn sec_20_send_requires_human_caller_and_reaches_provider() {
        let h = HumanCaller::test_only();
        let p = Recorder(Mutex::new(vec![]));
        let msg = OutgoingMessage { account: "a".into(), draft: None, thread: None, rfc822: b"Subject: hi\r\n\r\nx".to_vec() };
        let mut fut = send(&h, &p, msg.clone());
        let waker = Waker::from(std::sync::Arc::new(Noop));
        let r = match fut.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(r) => r,
            Poll::Pending => panic!("pending"),
        };
        assert_eq!(r.unwrap().message, MessageId::new("m1"));
        drop(fut);
        assert_eq!(p.0.lock().unwrap().as_slice(), &[msg]);
    }
}
