//! The reader pipeline for one message body: sanitise → remote-content policy →
//! dark-mode plan → render (Blitz), with automatic fallback to the simplified
//! renderer, and the per-message controls that re-render in place.

use crate::darkmode::{classify, plan, DarkPlan, DarkToggle};
use crate::fetch::{Answer, Fetcher};
use crate::net::LocalNet;
use crate::remote::{banner_in, decide, Banner, Decision, RemoteChoice, RemoteMode, RemotePolicy, TrackerList};
use crate::render::{reader_css, HtmlEngine, ReaderInk, RenderRequest, RenderedBody, RENDER_DEADLINE};
use crate::sanitize::{sanitize, Sanitized};
use crate::simplified::SimplifiedDoc;
use fini_mime::text::{blocks, paragraphs, TextBlock};
use fini_mime::ParsedMessage;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Reader settings that affect rendering.
#[derive(Debug, Clone)]
pub struct ReaderSettings {
    /// The app is in dark appearance.
    pub dark: bool,
    /// Setting: default of the Original/Adapted toggle (REQ-RDR-14).
    pub dark_default: DarkToggle,
    /// Card width in logical px.
    pub width: u32,
    pub scale: f32,
    /// Render deadline before falling back (REQ-RDR-08).
    pub deadline: Duration,
    /// Theme colours for the reader stylesheet (REQ-RDR-34).
    pub ink: ReaderInk,
}

impl Default for ReaderSettings {
    fn default() -> Self {
        Self { dark: false, dark_default: DarkToggle::Original, width: 640, scale: 1.0, deadline: RENDER_DEADLINE, ink: ReaderInk::default() }
    }
}

/// What the card shows for the body.
pub enum Body {
    Html(Box<dyn RenderedBody>),
    /// Option C, after a failure or timeout: the card shows the "simplified view" chip.
    Simplified(SimplifiedDoc),
    Plain(Vec<TextBlock>),
}

/// One opened message body.
pub struct OpenedBody {
    pub body: Body,
    pub banner: Option<Banner>,
    pub decisions: Vec<Decision>,
    pub dark: Option<DarkPlan>,
    pub quotes_expanded: bool,
    pub showing_plain: bool,
    /// Every URL the renderer asked for (all answered locally or refused).
    pub net: Arc<LocalNet>,
    sanitized: Option<Sanitized>,
    plain: Option<(String, bool, bool)>,
    sender: Option<String>,
    load_once: bool,
    settings: ReaderSettings,
    toggle: DarkToggle,
    cids: HashMap<String, Vec<u8>>,
}

/// Collaborators the pipeline needs.
pub struct Services<'a> {
    pub engine: &'a dyn HtmlEngine,
    pub fetcher: &'a dyn Fetcher,
    pub trackers: &'a TrackerList,
}

impl OpenedBody {
    pub fn open(msg: &ParsedMessage, settings: &ReaderSettings, policy: &RemotePolicy, svc: &Services) -> Self {
        let cids: HashMap<String, Vec<u8>> = msg
            .inline_parts
            .iter()
            .filter(|p| p.mime_type.starts_with("image/") && p.mime_type != "image/svg+xml")
            .map(|p| (p.content_id.clone(), p.bytes.clone()))
            .collect();
        let plain = msg.text_bodies.first().map(|t| (t.text.clone(), t.flowed, t.delsp));
        let sanitized = msg.html_bodies.first().map(|h| sanitize(h));
        let mut me = Self {
            body: Body::Plain(vec![]),
            banner: None,
            decisions: vec![],
            dark: None,
            quotes_expanded: false,
            showing_plain: sanitized.is_none(),
            net: Arc::new(LocalNet::default()),
            sanitized,
            plain,
            sender: msg.from_address(),
            load_once: false,
            settings: settings.clone(),
            toggle: settings.dark_default,
            cids,
        };
        me.refresh(policy, svc);
        me
    }

    /// Whether the "simplified view" chip shows.
    pub fn simplified_chip(&self) -> bool {
        matches!(self.body, Body::Simplified(_))
    }

    /// Rebuild the body in place from the current choices.
    fn refresh(&mut self, policy: &RemotePolicy, svc: &Services) {
        if self.showing_plain || self.sanitized.is_none() {
            let (t, f, d) = self.plain.clone().unwrap_or_default();
            self.body = Body::Plain(blocks(paragraphs(&t, f, d)));
            self.dark = None;
            return;
        }
        let s = self.sanitized.as_ref().unwrap();
        // The global mode first (REQ-SET-26, D167); the allow list and "load
        // once" count only under Ask. Trackers are decided before any of it.
        let allowed = match policy.mode {
            RemoteMode::Always => true,
            RemoteMode::Never => false,
            RemoteMode::Ask => self.load_once || self.sender.as_deref().is_some_and(|a| policy.allows(a)),
        };
        self.decisions = decide(&s.resources, allowed, svc.trackers);
        self.banner = banner_in(&self.decisions, policy.mode);
        let net = Arc::new(LocalNet::new(self.cids.clone()));
        for (r, d) in s.resources.iter().zip(&self.decisions) {
            if *d == Decision::Fetch {
                match svc.fetcher.ask(&r.url) {
                    Answer::Here(bytes) => net.provide(r.id, bytes),
                    Answer::Later(from) => net.expect(r.id, from, r.url.clone()),
                    Answer::No => {}
                }
            }
        }
        self.net = net.clone();
        let dark = plan(self.settings.dark, classify(&s.colours), self.toggle);
        let html = if self.quotes_expanded || !s.has_quotes { s.html.clone() } else { s.html_collapsed.clone() };
        let req = RenderRequest {
            html: html.clone(),
            width: self.settings.width,
            scale: self.settings.scale,
            scheme: dark.scheme,
            theme_css: dark.theme_css.clone(),
            reader_css: (!s.own_styles).then(|| reader_css(&self.settings.ink, dark.scheme)),
            net,
        };
        self.body = match svc.engine.render(req, self.settings.deadline) {
            Ok(r) => Body::Html(r),
            Err(_) => Body::Simplified(SimplifiedDoc::from_html(&html)),
        };
        self.dark = Some(dark);
    }

    /// A banner choice (REQ-RDR-11): takes effect without reopening.
    pub fn choose(&mut self, choice: RemoteChoice, policy: &mut RemotePolicy, svc: &Services) {
        match choice {
            RemoteChoice::LoadOnce => self.load_once = true,
            RemoteChoice::AlwaysFromSender => {
                if let Some(s) = &self.sender {
                    policy.senders.insert(s.clone());
                }
            }
            RemoteChoice::AlwaysFromDomain => {
                if let Some(d) = self.sender.as_deref().and_then(|s| s.rsplit('@').next()) {
                    policy.domains.insert(d.to_string());
                }
            }
        }
        self.refresh(policy, svc);
    }

    /// The Original/Adapted toggle (REQ-RDR-14).
    pub fn set_dark_toggle(&mut self, t: DarkToggle, policy: &RemotePolicy, svc: &Services) {
        self.toggle = t;
        self.refresh(policy, svc);
    }

    /// Draw the body under other settings (another appearance), keeping what
    /// was chosen for this message.
    pub fn set_settings(&mut self, settings: ReaderSettings, policy: &RemotePolicy, svc: &Services) {
        self.settings = settings;
        self.refresh(policy, svc);
    }

    /// The quote control (REQ-RDR-02).
    pub fn expand_quotes(&mut self, policy: &RemotePolicy, svc: &Services) {
        self.quotes_expanded = true;
        self.refresh(policy, svc);
    }

    /// Show the text/plain alternative instead of the HTML (REQ-RDR-15).
    pub fn show_plain(&mut self, on: bool, policy: &RemotePolicy, svc: &Services) {
        if self.plain.is_some() {
            self.showing_plain = on;
            self.refresh(policy, svc);
        }
    }

    /// The layout width in logical px.
    pub fn width(&self) -> u32 {
        self.settings.width
    }

    /// Lay the body out at `width` logical px, the reader column it is drawn
    /// in. The renderer relayouts in place, so nothing is fetched again; an
    /// engine that cannot is rendered afresh. True if anything changed.
    pub fn set_width(&mut self, width: u32, policy: &RemotePolicy, svc: &Services) -> bool {
        if width == self.settings.width {
            return false;
        }
        self.settings.width = width;
        match &mut self.body {
            Body::Html(r) => {
                if !r.resize(width) {
                    self.refresh(policy, svc);
                }
                true
            }
            _ => false,
        }
    }

    /// Take in the pictures that landed since the body was laid out
    /// (REQ-RDR-39). `line` is a place in the body, in logical px; the answer
    /// is where the text there is now.
    pub fn take_pictures(&mut self, line: f32) -> f32 {
        let Body::Html(r) = &mut self.body else { return line };
        match r.settle(line, self.settings.deadline) {
            Ok(now) => now,
            Err(_) => {
                let s = self.sanitized.as_ref().expect("an HTML body has HTML");
                let html = if self.quotes_expanded || !s.has_quotes { &s.html } else { &s.html_collapsed };
                self.body = Body::Simplified(SimplifiedDoc::from_html(html));
                line
            }
        }
    }

    /// The sanitised HTML handed to the renderer (for tests and "Open in browser").
    pub fn sanitized(&self) -> Option<&Sanitized> {
        self.sanitized.as_ref()
    }

    pub fn cids(&self) -> &HashMap<String, Vec<u8>> {
        &self.cids
    }
}
