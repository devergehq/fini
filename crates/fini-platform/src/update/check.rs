//! One update check: read the release list, download, verify, stage (REQ-PLT-14, D156;
//! ported from Allele DEV-1494). Blocking; the app runs it on a background thread.
//!
//! HTTP goes through the system `curl`: four requests a day do not justify an HTTP client
//! in the platform crate, and `/usr/bin/curl` ships with every macOS and uses its TLS.
//! curl makes one request at a time and never follows a redirect itself: [`Http::fetch`]
//! checks each address, the first and every one it leads to, against
//! [`super::url_allowed`] before asking for it.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::release::{self, Candidate, Selection, Version};
use super::verify;

/// The file in the cache root that records a failed install, written by the swap helper
/// and read at the next launch.
pub const FAILURE_FILE: &str = "last-update-failure";

/// Where updates are downloaded and staged: `~/Library/Caches/<bundle id>/updates`.
pub fn cache_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Caches").join(crate::identity::BUNDLE_ID).join("updates"))
}

/// Record why an install failed, for the next launch to show.
pub fn record_failure(root: &Path, why: &str) {
    let _ = std::fs::create_dir_all(root);
    if let Err(e) = std::fs::write(root.join(FAILURE_FILE), why) {
        tracing::warn!("update: could not record the failure: {e}");
    }
}

/// Read and clear the recorded failure, if any.
pub fn take_failure(root: &Path) -> Option<String> {
    let path = root.join(FAILURE_FILE);
    let why = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let why = why.trim().to_string();
    (!why.is_empty()).then_some(why)
}

/// A verified update, ready to swap in at quit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub version: Version,
    /// The verified `Fini.app` in the cache.
    pub app: PathBuf,
    /// The release's page, for "Release notes".
    pub release_url: String,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    UpToDate,
    /// The newest release is the one already staged.
    AlreadyStaged,
    /// A newer release exists but its assets are not uploaded yet.
    Incomplete(Version),
    Staged(Staged),
    /// Why the check, download or verification failed. Nothing was staged.
    Failed(String),
}

/// Run one check against GitHub. `team` is the Team ID the download must be signed by;
/// `staged` is the version already staged, if any.
pub fn run(team: &str, current: Version, staged: Option<Version>) -> Outcome {
    let Some(root) = cache_root() else {
        return Outcome::Failed("no cache folder".to_string());
    };
    let json = match GITHUB.get(&release::releases_url()) {
        Ok(json) => json,
        Err(e) => return Outcome::Failed(format!("could not reach GitHub: {e}")),
    };
    let releases = match release::parse_releases(&json) {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(format!("unexpected release list: {e}")),
    };
    let candidate = match release::select(current, &releases) {
        Selection::UpToDate => return Outcome::UpToDate,
        Selection::Incomplete(v) => return Outcome::Incomplete(v),
        Selection::Ready(c) => c,
    };
    if staged == Some(candidate.version) {
        return Outcome::AlreadyStaged;
    }
    match fetch_and_verify(&GITHUB, &root, &candidate, &verify::requirement(team)) {
        Ok(app) => {
            tracing::info!("update: v{} verified and staged at {}", candidate.version, app.display());
            Outcome::Staged(Staged { version: candidate.version, app, release_url: candidate.release_url })
        }
        Err(e) => {
            tracing::warn!("update: v{} discarded: {e}", candidate.version);
            Outcome::Failed(e)
        }
    }
}

/// Download the zip and its `.sha256`, check the digest, unzip, check the signature and the
/// version. On any failure the version's folder is removed, so nothing half-checked stays;
/// on success every other version's folder is.
fn fetch_and_verify(http: &Http, root: &Path, c: &Candidate, requirement: &str) -> Result<PathBuf, String> {
    let dir = root.join(c.version.to_string());
    let result = (|| {
        // Start clean: a folder left by an interrupted run is not trusted.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        let (zip_name, _) = release::asset_names(&c.tag);
        let zip = dir.join(&zip_name);
        http.download(&c.zip_url, &zip)?;
        let sha_text = String::from_utf8_lossy(&http.get(&c.sha256_url)?).into_owned();
        verify::check_sha256(&zip, &sha_text)?;
        let extract = dir.join("extract");
        run_tool(Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(&zip).arg(&extract), "ditto")?;
        let _ = std::fs::remove_file(&zip);
        staged_app_checks(&extract.join("Fini.app"), c.version, |app| verify::codesign_verify(app, requirement), verify::bundle_version)
    })();
    match &result {
        // Older staged versions go only once this one is verified, so a failed download
        // never deletes an update that is ready to install.
        Ok(_) => clear_other_versions(root, c.version),
        Err(_) => {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    result
}

/// The checks an unzipped app must pass: it exists, its signature satisfies the team
/// requirement, and its version equals the release's.
pub fn staged_app_checks(
    app: &Path,
    want: Version,
    signature: impl FnOnce(&Path) -> Result<(), String>,
    version_of: impl FnOnce(&Path) -> Result<String, String>,
) -> Result<PathBuf, String> {
    if !app.is_dir() {
        return Err("the zip does not contain Fini.app".to_string());
    }
    signature(app)?;
    let got = version_of(app)?;
    if Version::parse(&got) != Some(want) {
        return Err(format!("the app inside says version {got}, the release is v{want}"));
    }
    Ok(app.to_path_buf())
}

/// Remove staged or partial downloads of any version but `keep`.
fn clear_other_versions(root: &Path, keep: Version) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let keep = keep.to_string();
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy() != keep && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// How many redirects one download may take. GitHub's assets need one.
const MAX_REDIRECTS: usize = 5;

/// Which addresses may be asked for, and curl's `--proto` for them.
struct Http {
    allowed: fn(&str) -> bool,
    proto: &'static str,
}

/// What the updater uses: HTTPS to [`super::ALLOWED_UPDATE_HOSTS`]. Only tests use another.
const GITHUB: Http = Http { allowed: super::url_allowed, proto: "=https" };

impl Http {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.fetch(url, None)
    }

    fn download(&self, url: &str, dest: &Path) -> Result<(), String> {
        self.fetch(url, Some(dest)).map(drop)
    }

    /// Fetch `url` into `dest`, or return its body. Each address is checked before it is
    /// asked for, and at most [`MAX_REDIRECTS`] redirects are taken.
    fn fetch(&self, url: &str, dest: Option<&Path>) -> Result<Vec<u8>, String> {
        let mut url = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            if !(self.allowed)(&url) {
                return Err(format!("{} is not an allowed update host", host(&url)));
            }
            let (status, next, body) = self.request(&url, dest)?;
            match (status, next) {
                (200, _) => return Ok(body),
                (300..=399, Some(next)) => url = next,
                (status, _) => return Err(format!("{} answered {status}", host(&url))),
            }
        }
        Err(format!("too many redirects, the last to {}", host(&url)))
    }

    /// One request to one address: its status, where it redirects to, and its body (empty
    /// when it went to `dest`).
    fn request(&self, url: &str, dest: Option<&Path>) -> Result<(u16, Option<String>, Vec<u8>), String> {
        let mut cmd = curl(self.proto);
        if let Some(dest) = dest {
            cmd.arg("--output").arg(dest);
        }
        let out = cmd.arg(url).output().map_err(|e| format!("could not run curl: {e}"))?;
        // The body has stdout to itself; `--write-out` puts its line last on stderr.
        let said = String::from_utf8_lossy(&out.stderr);
        let (errors, result) = said.trim_end_matches('\n').rsplit_once('\n').unwrap_or(("", said.trim_end_matches('\n')));
        if !out.status.success() {
            return Err(format!("{}: {}", host(url), errors.trim()));
        }
        let (status, next) = result.split_once(' ').unwrap_or((result, ""));
        let status = status.parse().map_err(|_| format!("{}: no status from curl", host(url)))?;
        Ok((status, (!next.is_empty()).then(|| next.to_string()), out.stdout))
    }
}

/// The common `curl` arguments: one request, no redirects followed, fail on HTTP errors,
/// bounded time. `-q` must come first: it keeps the user's `~/.curlrc` out, and `--noproxy`
/// keeps out proxy variables, so nothing but the address given is contacted.
fn curl(proto: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args([
        "-q",
        "--silent",
        "--show-error",
        "--fail",
        "--globoff",
        "--proto",
        proto,
        "--noproxy",
        "*",
        "--connect-timeout",
        "20",
        "--max-time",
        "900",
        "--retry",
        "2",
        "--header",
        "Accept: application/vnd.github+json",
        "--user-agent",
        concat!("Fini/", env!("CARGO_PKG_VERSION")),
        "--write-out",
        "%{stderr}%{http_code} %{redirect_url}",
    ]);
    cmd
}

/// The host in `url`, for a message: the rest of an asset's address is a signed key.
fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or("").chars().filter(|c| !c.is_control()).take(100).collect()
}

fn run_tool(cmd: &mut Command, name: &str) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("could not run {name}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{name} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn app_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Fini.app");
        std::fs::create_dir_all(&app).unwrap();
        (dir, app)
    }

    #[test]
    fn plt_14_a_staged_app_whose_version_differs_from_the_tag_is_rejected() {
        let (_d, app) = app_dir();
        let err = staged_app_checks(&app, v("0.2.0"), |_| Ok(()), |_| Ok("0.1.9".into())).unwrap_err();
        assert!(err.contains("0.1.9"), "{err}");
        assert_eq!(staged_app_checks(&app, v("0.2.0"), |_| Ok(()), |_| Ok("0.2.0".into())), Ok(app.clone()));
    }

    #[test]
    fn plt_14_a_staged_app_failing_the_signature_check_is_rejected() {
        let (_d, app) = app_dir();
        let err = staged_app_checks(&app, v("0.2.0"), |_| Err("codesign rejected".into()), |_| Ok("0.2.0".into())).unwrap_err();
        assert_eq!(err, "codesign rejected");
    }

    #[test]
    fn plt_14_a_zip_without_fini_app_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let err = staged_app_checks(&dir.path().join("Fini.app"), v("0.2.0"), |_| Ok(()), |_| Ok("0.2.0".into())).unwrap_err();
        assert!(err.contains("does not contain Fini.app"));
    }

    #[test]
    fn plt_14_a_url_off_the_allowed_hosts_is_never_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let err = GITHUB.download("https://evil.example/Fini.zip", &dir.path().join("x")).unwrap_err();
        assert!(err.contains("not an allowed update host"));
        assert!(GITHUB.get("http://github.com/devergehq/fini").unwrap_err().contains("not an allowed update host"));
    }

    /// A loopback server that answers each path with `answer`, and keeps what it was asked.
    fn server(answer: impl Fn(&str) -> String + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let head: Vec<String> =
                    BufReader::new(&conn).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let Some(path) = head.first().and_then(|l| l.split(' ').nth(1)).map(str::to_string) else { continue };
                log.lock().unwrap().push(head.join("\n"));
                let _ = conn.write_all(answer(&path).as_bytes());
            }
        });
        (at, asked)
    }

    fn ok(body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    fn redirect(to: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved")
    }

    /// Any loopback server is allowed, except a path under `/off-list/`.
    const LOOPBACK: Http =
        Http { allowed: |u| u.starts_with("http://127.0.0.1:") && !u.contains("/off-list/"), proto: "=http" };

    const ASSET: &str = "/devergehq/fini/releases/download/v0.2.0/Fini-v0.2.0-macos.zip";

    /// What github.com answered for a release asset on 2026-12-26, with the ids and the
    /// signature made up: one 302 to the asset host, with a long signed query.
    fn signed_asset_path() -> String {
        format!(
            "/github-production-release-asset/1/0-0-0-0-0?sp=r&sv=2018-11-09&sr=b&sig={}%3D&jwt={}&response-content-disposition=attachment%3B%20filename%3DFini-v0.2.0-macos.zip&response-content-type=application%2Foctet-stream",
            "a".repeat(43),
            "b".repeat(400)
        )
    }

    #[test]
    fn plt_14_a_github_shaped_release_download_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Fini.zip");
        let (cdn, at_cdn) = server(|_| ok("the zip"));
        let (github, at_github) = server(move |_| redirect(&format!("{cdn}{}", signed_asset_path())));
        LOOPBACK.download(&format!("{github}{ASSET}"), &file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "the zip");
        assert_eq!(LOOPBACK.get(&format!("{github}{ASSET}")).unwrap(), b"the zip", "only the last answer's body");
        assert_eq!(at_github.lock().unwrap().len(), 2);
        // The signed address arrives as GitHub wrote it.
        assert!(at_cdn.lock().unwrap()[0].starts_with(&format!("GET {} ", signed_asset_path())));
        // And both real hosts pass the rule the app uses.
        assert!((GITHUB.allowed)(&format!("https://github.com{ASSET}")));
        assert!((GITHUB.allowed)(&format!("https://release-assets.githubusercontent.com{}", signed_asset_path())));
    }

    #[test]
    fn plt_14_a_redirect_off_the_allowed_hosts_is_refused_and_nothing_is_staged() {
        let root = tempfile::tempdir().unwrap();
        let (other, at_other) = server(|_| ok("the zip"));
        let other_host = other.trim_start_matches("http://").to_string();
        // The second hop is the one that leaves the list, so later hops are checked too.
        let (first, at_first) = server(move |p| match p {
            "/zip" => redirect("/next"),
            _ => redirect(&format!("{other}/off-list/Fini.zip?sig=secret")),
        });
        let candidate = Candidate {
            version: v("0.2.0"),
            tag: "v0.2.0".into(),
            zip_url: format!("{first}/zip"),
            sha256_url: format!("{first}/zip.sha256"),
            release_url: String::new(),
        };
        let err = fetch_and_verify(&LOOPBACK, root.path(), &candidate, "").unwrap_err();
        assert_eq!(err, format!("{other_host} is not an allowed update host"));
        assert_eq!(at_first.lock().unwrap().len(), 2);
        assert!(at_other.lock().unwrap().is_empty(), "nothing was sent there");
        assert!(!root.path().join("0.2.0").exists());
    }

    #[test]
    fn plt_14_redirects_are_limited() {
        let (at, asked) = server(|p| redirect(if p == "/a" { "/b" } else { "/a" }));
        let err = LOOPBACK.get(&format!("{at}/a")).unwrap_err();
        assert!(err.starts_with("too many redirects"), "{err}");
        assert_eq!(asked.lock().unwrap().len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn plt_14_the_users_curl_config_is_not_read() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(".curlrc"), "header = \"X-From-Curlrc: yes\"\n").unwrap();
        let (at, asked) = server(|_| ok("x"));
        let out = curl("=http").env("CURL_HOME", home.path()).env("HOME", home.path()).arg(&at).output().unwrap();
        assert!(out.status.success());
        let head = asked.lock().unwrap()[0].clone();
        assert!(head.contains("User-Agent: Fini/") && !head.contains("X-From-Curlrc"), "{head}");
    }

    #[test]
    fn plt_14_an_http_error_names_the_host_and_the_reason() {
        let (at, _) = server(|_| "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
        let err = LOOPBACK.get(&format!("{at}/x?sig=secret")).unwrap_err();
        assert!(err.starts_with("127.0.0.1:") && err.contains("404") && !err.contains("secret"), "{err}");
    }

    #[test]
    fn plt_14_a_recorded_failure_is_read_once() {
        let dir = tempfile::tempdir().unwrap();
        record_failure(dir.path(), "could not move the new version into place\n");
        assert_eq!(take_failure(dir.path()).as_deref(), Some("could not move the new version into place"));
        assert_eq!(take_failure(dir.path()), None);
    }

    #[test]
    fn plt_14_other_versions_are_cleared_before_staging() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["0.1.9", "0.2.0"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        std::fs::write(dir.path().join(FAILURE_FILE), "x").unwrap();
        clear_other_versions(dir.path(), v("0.2.0"));
        assert!(!dir.path().join("0.1.9").exists());
        assert!(dir.path().join("0.2.0").exists());
        assert!(dir.path().join(FAILURE_FILE).exists());
    }
}
