//! Fini's own HTTP client for allowed remote resources (REQ-RDR-12): no cookies,
//! no `Referer`, a generic user agent. The renderer never fetches; it receives bytes.

use crate::pictures::Pictures;
use std::sync::Arc;
use std::time::Duration;

/// The generic user agent sent with every remote-content request.
pub const GENERIC_USER_AGENT: &str = "Mozilla/5.0";

/// Fetches one URL. A trait so tests can count calls.
pub trait Fetcher: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;

    /// What there is of `url` now. A fetcher that downloads beside the caller
    /// says [`Answer::Later`]; the others wait for it.
    fn ask(&self, url: &str) -> Answer {
        self.get(url).map_or(Answer::No, Answer::Here)
    }
}

pub enum Answer {
    Here(Vec<u8>),
    /// It lands in the document once it is here.
    Later(Arc<Pictures>),
    No,
}

/// ureq without its cookie store; it sends no `Referer`.
pub struct HttpFetcher {
    agent: ureq::Agent,
    limit: u64,
}

impl HttpFetcher {
    /// A client that refuses a body over `bytes`.
    pub fn with_limit(bytes: u64) -> Self {
        Self { limit: bytes, ..Self::default() }
    }
}

impl Default for HttpFetcher {
    fn default() -> Self {
        let config = ureq::Agent::config_builder()
            .user_agent(GENERIC_USER_AGENT)
            .timeout_global(Some(Duration::from_secs(15)))
            .max_redirects(5)
            .https_only(false)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            limit: 25 * 1024 * 1024,
        }
    }
}

impl Fetcher for HttpFetcher {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let u = if url.starts_with("//") { format!("https:{url}") } else { url.to_string() };
        let mut resp = self.agent.get(&u).header("Accept", "image/*,*/*;q=0.8").call().map_err(|e| e.to_string())?;
        resp.body_mut()
            .with_config()
            .limit(self.limit)
            .read_to_vec()
            .map_err(|e| e.to_string())
    }
}
