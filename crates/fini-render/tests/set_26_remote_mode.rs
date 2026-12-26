//! REQ-SET-26 (D167): the global remote-content mode. Ask is today's
//! behaviour; Always loads every non-tracker image with no banner; Never
//! blocks and offers no Load choice. Trackers are blocked in every mode.
//! Images come from a local server on 127.0.0.1:0, never the network.

mod common;
use common::*;

use fini_mime::ParsedMessage;
use fini_render::reader::{Body, OpenedBody, ReaderSettings, Services};
use fini_render::remote::{RemoteChoice, RemoteMode, RemotePolicy};
use fini_render::render::BlitzEngine;

fn settings() -> ReaderSettings {
    ReaderSettings { width: 400, scale: 1.0, deadline: common::PATIENT, ..Default::default() }
}

/// One normal image and one 1 × 1 tracking pixel, both on the local server.
fn newsletter(server: &MockServer) -> String {
    format!(
        "<p>Hello</p><img src=\"{}\"><img src=\"{}\" width=\"1\" height=\"1\">",
        server.url("/photo.png"),
        server.url("/open.gif")
    )
}

fn red(b: &mut OpenedBody) -> usize {
    match &mut b.body {
        Body::Html(r) => {
            let h = r.height().clamp(1.0, 3000.0);
            count_near(&r.paint(0.0, h).unwrap(), [255, 0, 0], 10)
        }
        _ => panic!("html"),
    }
}

fn paths(server: &MockServer) -> Vec<String> {
    server.requests().into_iter().map(|r| r.path).collect()
}

#[test]
fn set_26_ask_is_the_default_and_keeps_the_banner() {
    assert_eq!(RemotePolicy::default().mode, RemoteMode::Ask, "Ask is the default");
    let server = MockServer::start(png(40, 40, [255, 0, 0]));
    let fetcher = CountingFetcher::default();
    let t = trackers();
    let svc = Services { engine: &BlitzEngine, fetcher: &fetcher, trackers: &t };
    let mut b = OpenedBody::open(&ParsedMessage::parse(&html_message("news@shop.example", &newsletter(&server))), &settings(), &RemotePolicy::default(), &svc);
    assert!(paths(&server).is_empty(), "nothing is fetched under Ask");
    let banner = b.banner.clone().expect("Ask shows the banner");
    assert_eq!(banner.blocked, 1);
    assert_eq!(banner.trackers_blocked, 1);
    assert_eq!(banner.choices, [RemoteChoice::LoadOnce, RemoteChoice::AlwaysFromSender, RemoteChoice::AlwaysFromDomain]);
    assert_eq!(red(&mut b), 0);
}

#[test]
fn set_26_always_loads_images_without_a_banner_and_still_blocks_the_tracker() {
    let server = MockServer::start(png(40, 40, [255, 0, 0]));
    let fetcher = CountingFetcher::default();
    let t = trackers();
    let svc = Services { engine: &BlitzEngine, fetcher: &fetcher, trackers: &t };
    let policy = RemotePolicy { mode: RemoteMode::Always, ..Default::default() };
    // A sender on no allow list.
    let html = format!("{}<img src=\"https://tracker.test/open.gif\">", newsletter(&server));
    let mut b = OpenedBody::open(&ParsedMessage::parse(&html_message("stranger@unknown.example", &html)), &settings(), &policy, &svc);
    assert_eq!(paths(&server), ["/photo.png"], "only the normal image is requested; the 1 × 1 pixel is not");
    assert!(red(&mut b) > 1000, "the image is drawn");
    let banner = b.banner.clone().expect("a quiet tracker note");
    assert_eq!(banner.blocked, 0, "no remote-content banner under Always");
    assert_eq!(banner.trackers_blocked, 2, "the 1 × 1 pixel and the tracker-list host");
    assert_eq!(banner.text, "2 trackers blocked");
    assert!(banner.choices.is_empty(), "nothing to choose");
    assert!(banner.ip_note.is_none());
    // No trackers at all: no banner of any kind.
    let clean = format!("<img src=\"{}\">", server.url("/second.png"));
    let b = OpenedBody::open(&ParsedMessage::parse(&html_message("stranger@unknown.example", &clean)), &settings(), &policy, &svc);
    assert!(b.banner.is_none(), "no banner when nothing was blocked");
}

#[test]
fn set_26_never_blocks_without_offering_load() {
    let server = MockServer::start(png(40, 40, [255, 0, 0]));
    let fetcher = CountingFetcher::default();
    let t = trackers();
    let svc = Services { engine: &BlitzEngine, fetcher: &fetcher, trackers: &t };
    // Even an allow-listed sender stays blocked under Never.
    let mut policy = RemotePolicy { mode: RemoteMode::Never, ..Default::default() };
    policy.senders.insert("news@shop.example".into());
    let mut b = OpenedBody::open(&ParsedMessage::parse(&html_message("news@shop.example", &newsletter(&server))), &settings(), &policy, &svc);
    assert!(paths(&server).is_empty(), "nothing is fetched under Never");
    let banner = b.banner.clone().expect("Never still says what was blocked");
    assert_eq!(banner.blocked, 1);
    assert!(banner.choices.is_empty(), "no Load choice is offered: {:?}", banner.choices);
    assert!(banner.text.contains("blocked"), "{}", banner.text);
    // ⇧⌘I (Load remote content) reaches the same path as Load once: it does nothing.
    b.choose(RemoteChoice::LoadOnce, &mut policy, &svc);
    assert!(paths(&server).is_empty(), "load once is ignored under Never");
    assert_eq!(red(&mut b), 0);
}

#[test]
fn set_26_mode_round_trips_through_json() {
    for (mode, s) in [(RemoteMode::Ask, "\"ask\""), (RemoteMode::Always, "\"always\""), (RemoteMode::Never, "\"never\"")] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), s);
        assert_eq!(serde_json::from_str::<RemoteMode>(s).unwrap(), mode);
    }
    assert_eq!(RemoteMode::parse("block"), RemoteMode::Ask, "0.1.14's block reads as Ask");
    assert_eq!(RemoteMode::parse("load"), RemoteMode::Always, "0.1.14's load reads as Always");
    assert_eq!(RemoteMode::parse("never"), RemoteMode::Never);
}
