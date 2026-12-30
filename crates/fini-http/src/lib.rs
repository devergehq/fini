//! How long Fini waits for a mail or calendar provider (REQ-PRV-44): a limit on silence,
//! never on a whole request, because a large message takes long on a slow line. Every
//! request to a provider goes through [`Http::send`], so this is the one place that decides.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Frame, SizeHint};
use tokio::time::Instant;

/// How long each kind of silence may last. The clock stands still while the Mac sleeps:
/// after a wake a request has what was left of its limit.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Until a connection is made, its TLS handshake included.
    pub connect: Duration,
    /// Without a byte either way.
    pub silence: Duration,
    /// For the answer to a large request. Its last bytes are still in the system's buffers
    /// (up to some megabytes) when Fini has handed them over, so this includes sending them.
    pub answer: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { connect: Duration::from_secs(15), silence: Duration::from_secs(60), answer: Duration::from_secs(300) }
    }
}

/// A larger request body is handed over in pieces of this size, and each one counts as a
/// sign of life.
const PIECE: usize = 16 * 1024;

#[derive(Debug)]
pub enum Error {
    Http(reqwest::Error),
    /// The server said nothing for as long as [`Limits`] allows.
    Silent,
}

impl Error {
    /// No connection came about, so the server cannot have the request.
    pub fn unreached(&self) -> bool {
        matches!(self, Error::Http(e) if e.is_connect() || e.is_builder())
    }
}

/// Never with the address: it can name a message or a person.
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Http(e) if e.is_timeout() => f.write_str("timed out"),
            Error::Http(e) if e.is_connect() => f.write_str("no connection"),
            Error::Http(e) if e.is_body() || e.is_decode() => f.write_str("the answer broke off"),
            Error::Http(_) => f.write_str("the connection failed"),
            Error::Silent => f.write_str("no answer in time"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Http(e) => Some(e),
            Error::Silent => None,
        }
    }
}

/// An HTTP client that gives up on a silent server.
#[derive(Clone, Debug)]
pub struct Http {
    client: reqwest::Client,
    limits: Limits,
}

impl Http {
    pub fn new(limits: Limits) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Fini")
            .connect_timeout(limits.connect)
            .build()
            .expect("http client");
        Http { client, limits }
    }

    /// Start a request; [`Self::send`] sends it.
    pub fn request(&self, method: reqwest::Method, url: impl reqwest::IntoUrl) -> reqwest::RequestBuilder {
        self.client.request(method, url)
    }

    pub async fn send(&self, request: reqwest::RequestBuilder) -> Result<Reply, Error> {
        let mut request = request.build().map_err(Error::Http)?;
        let last = Arc::new(Mutex::new(Moved { at: Instant::now(), left: 0 }));
        let bytes = request.body().and_then(|b| b.as_bytes()).filter(|b| b.len() > PIECE).map(Bytes::copy_from_slice);
        let large = bytes.is_some();
        if let Some(b) = bytes {
            last.lock().unwrap().left = b.len();
            *request.body_mut() = Some(reqwest::Body::wrap(Pieces { rest: b, last: last.clone() }));
        }
        let answer = self.client.execute(request);
        tokio::pin!(answer);
        loop {
            let end = {
                let m = last.lock().unwrap();
                m.at + if large && m.left == 0 { self.limits.answer } else { self.limits.silence }
            };
            tokio::select! {
                biased;
                r = &mut answer => return r.map(|inner| Reply { inner, silence: self.limits.silence }).map_err(Error::Http),
                _ = tokio::time::sleep_until(end) => {
                    // Bytes may have gone since `end` was worked out.
                    let m = last.lock().unwrap();
                    if m.at + if large && m.left == 0 { self.limits.answer } else { self.limits.silence } <= Instant::now() {
                        return Err(Error::Silent);
                    }
                }
            }
        }
    }
}

/// The body's last sign of life, and how much of it is still to go.
struct Moved {
    at: Instant,
    left: usize,
}

struct Pieces {
    rest: Bytes,
    last: Arc<Mutex<Moved>>,
}

impl http_body::Body for Pieces {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.rest.is_empty() {
            return Poll::Ready(None);
        }
        let n = self.rest.len().min(PIECE);
        let piece = self.rest.split_to(n);
        *self.last.lock().unwrap() = Moved { at: Instant::now(), left: self.rest.len() };
        Poll::Ready(Some(Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.rest.len() as u64)
    }
}

/// An answer whose body is read under the same limit.
#[derive(Debug)]
pub struct Reply {
    inner: reqwest::Response,
    silence: Duration,
}

impl Reply {
    pub fn status(&self) -> reqwest::StatusCode {
        self.inner.status()
    }

    pub fn headers(&self) -> &reqwest::header::HeaderMap {
        self.inner.headers()
    }

    /// The next part of the body; `None` at its end.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        match tokio::time::timeout(self.silence, self.inner.chunk()).await {
            Ok(r) => r.map_err(Error::Http),
            Err(_) => Err(Error::Silent),
        }
    }

    pub async fn text(mut self) -> Result<String, Error> {
        let mut all = Vec::new();
        while let Some(c) = self.chunk().await? {
            all.extend_from_slice(&c);
        }
        Ok(String::from_utf8(all).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }
}
