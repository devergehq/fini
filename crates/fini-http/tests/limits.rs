//! REQ-PRV-44 against servers on 127.0.0.1 that are slow or say nothing.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fini_http::{Error, Http, Limits};
use reqwest::Method;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const MS: fn(u64) -> Duration = Duration::from_millis;

fn http() -> Http {
    Http::new(Limits { connect: MS(400), silence: MS(400), answer: MS(3000) })
}

#[derive(Clone, Copy)]
struct Server {
    /// Reads this many bytes, then no more.
    take: usize,
    /// Waits this long after each 64 KB.
    every: Duration,
    /// Its answer, in pieces this far apart. Then silence.
    says: &'static [&'static str],
    apart: Duration,
}

const SILENT: Server = Server { take: usize::MAX, every: Duration::ZERO, says: &[], apart: Duration::ZERO };

async fn serve(s: Server) -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<u8>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = l.local_addr().unwrap().to_string();
    let got = Arc::new(AtomicUsize::new(0));
    let head = Arc::new(std::sync::Mutex::new(vec![]));
    let (g, h) = (got.clone(), head.clone());
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let (g, h) = (g.clone(), h.clone());
            tokio::spawn(async move {
                let mut buf = vec![0; 64 * 1024];
                let mut all = vec![];
                let mut whole = usize::MAX;
                while all.len() < whole && all.len() < s.take {
                    let Ok(n @ 1..) = c.read(&mut buf).await else { return };
                    all.extend_from_slice(&buf[..n]);
                    g.fetch_add(n, SeqCst);
                    if whole == usize::MAX {
                        if let Some(at) = all.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&all[..at]).to_lowercase();
                            let body = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
                            whole = at + 4 + body;
                        }
                    }
                    tokio::time::sleep(s.every).await;
                }
                *h.lock().unwrap() = all;
                for part in s.says {
                    c.write_all(part.as_bytes()).await.unwrap();
                    tokio::time::sleep(s.apart).await;
                }
                std::future::pending::<()>().await;
            });
        }
    });
    (url, got, head)
}

/// So that a limit that does not work fails its test and does not hang it.
async fn within<T>(what: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), what).await.expect("still waiting")
}

async fn get(http: &Http, url: &str) -> Result<fini_http::Reply, Error> {
    within(http.send(http.request(Method::GET, format!("http://{url}/")))).await
}

const OK: &str = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n";

#[tokio::test]
async fn prv_44_an_upload_that_takes_longer_than_the_limit_goes_through_whole() {
    let (url, _, got) = serve(Server { every: MS(5), says: &[OK, "ok"], ..SILENT }).await;
    let body: Vec<u8> = (0..20_000_000u32).map(|i| (i % 251) as u8).collect();
    let (http, start) = (http(), Instant::now());
    let r = within(http.send(http.request(Method::POST, format!("http://{url}/")).body(body.clone()))).await.unwrap();
    assert_eq!(r.text().await.unwrap(), "ok");
    assert!(start.elapsed() > MS(1000), "well past the limit on silence: {:?}", start.elapsed());
    let got = got.lock().unwrap();
    assert!(got.ends_with(&body), "every byte, in order");
    assert!(!String::from_utf8_lossy(&got[..400]).to_lowercase().contains("chunked"));
}

#[tokio::test]
async fn prv_44_a_silent_server_ends_the_request() {
    let (url, ..) = serve(SILENT).await;
    let start = Instant::now();
    let e = get(&http(), &url).await.unwrap_err();
    assert!(matches!(e, Error::Silent) && !e.unreached(), "{e:?}");
    assert!((MS(400)..MS(2800)).contains(&start.elapsed()), "{:?}", start.elapsed());
}

#[tokio::test]
async fn prv_44_an_upload_that_stops_part_way_ends() {
    let (url, got, _) = serve(Server { take: 100_000, ..SILENT }).await;
    let (http, start) = (http(), Instant::now());
    let e = within(http.send(http.request(Method::POST, format!("http://{url}/")).body(vec![0; 30_000_000]))).await.unwrap_err();
    assert!(matches!(e, Error::Silent), "{e:?}");
    assert!(start.elapsed() < MS(2800), "the silence limit, not the answer's: {:?}", start.elapsed());
    assert!(got.load(SeqCst) < 30_000_000);
}

/// What Fini handed over last may still be on its way for a while.
#[tokio::test]
async fn prv_44_the_answer_to_a_large_request_gets_longer() {
    let http = http();
    for (size, least, most) in [(1_000, MS(400), MS(2800)), (200_000, MS(3000), MS(30_000))] {
        let (url, ..) = serve(SILENT).await;
        let start = Instant::now();
        let e = within(http.send(http.request(Method::POST, format!("http://{url}/")).body(vec![0; size]))).await.unwrap_err();
        assert!(matches!(e, Error::Silent), "{e:?}");
        assert!((least..most).contains(&start.elapsed()), "{size}: {:?}", start.elapsed());
    }
}

#[tokio::test]
async fn prv_44_an_answer_may_be_slow_but_not_stop() {
    let (url, ..) = serve(Server { says: &["HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\n", "a", "b", "c", "d", "e", "f"], apart: MS(100), ..SILENT }).await;
    let start = Instant::now();
    assert_eq!(get(&http(), &url).await.unwrap().text().await.unwrap(), "abcdef");
    assert!(start.elapsed() > MS(400));
    let (url, ..) = serve(Server { says: &["HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nabc"], ..SILENT }).await;
    let e = within(get(&http(), &url).await.unwrap().text()).await.unwrap_err();
    assert!(matches!(e, Error::Silent), "{e:?}");
}

/// Nobody listens, or somebody does and never finishes the TLS handshake.
#[tokio::test]
async fn prv_44_no_connection_is_told_from_no_answer() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nobody = format!("http://{}/", l.local_addr().unwrap());
    drop(l);
    let mute = format!("https://{}/", serve(SILENT).await.0);
    let http = http();
    for url in [nobody, mute] {
        let e = within(http.send(http.request(Method::GET, &url))).await.unwrap_err();
        assert!(e.unreached(), "{url}: {e:?}");
        assert!(!e.to_string().contains("127.0.0.1"), "{e}");
    }
}

/// Eight hours pass in the middle of a request. A clock that ran on ends it at
/// once; macOS's stands still, and then what was left of the limit is.
#[tokio::test]
async fn prv_44_a_request_does_not_outlive_a_sleep() {
    let (url, got, _) = serve(SILENT).await;
    let http = Http::new(Limits::default());
    let asking = tokio::spawn(async move { get(&http, &url).await.map(|_| ()) });
    while got.load(SeqCst) == 0 {
        tokio::time::sleep(MS(5)).await;
    }
    assert!(!asking.is_finished());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(8 * 3600)).await;
    let e = asking.await.unwrap().unwrap_err();
    assert!(matches!(e, Error::Silent), "{e:?}");
}
