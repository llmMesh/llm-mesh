//! Asking GitHub for the newest release, and downloading it.

use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, Proxy};

pub use super::CouldNotAsk;
use super::UpdateProblem;
use super::Version;
use super::log;
use super::release::{self, Program, Release, asset_name};

/// The user agent that GitHub asks for, and nothing else that tells of this machine.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const USER_AGENT: &str = "llm-mesh";
/// How long the check has in all.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) const CHECK_TOTAL: Duration = Duration::from_secs(30);
/// The most of the answer that is read, 1 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) const CHECK_LIMIT: u64 = 1024 * 1024;
/// How long a download may go without a byte.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) const DOWNLOAD_SILENCE: Duration = Duration::from_secs(30);
/// The most memory reserved before the first byte: what `newer` allows for a zip, 100 MB.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
const MOST_RESERVED: u64 = 100 * 1024 * 1024;

/// Where the check and the download go, and whether plain HTTP is allowed.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) struct Where {
    pub(crate) api: String,
    pub(crate) web: String,
    pub(crate) only_https: bool,
}

/// The addresses of this build: GitHub's, or the one built in for tests of the update.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) fn where_to_ask() -> Where {
    Where::from_built(option_env!("LLM_MESH_UPDATE_URL"))
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
impl Where {
    /// `built` counts only when it is a plain HTTP address of this machine, for a stand-in.
    pub(crate) fn from_built(built: Option<&str>) -> Self {
        const LOCAL: &str = "http://127.0.0.1:";
        if let Some(url) = built.filter(|url| url.starts_with(LOCAL)) {
            let rest = &url[LOCAL.len()..];
            let port = rest.strip_suffix('/').unwrap_or(rest);
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) {
                let url = format!("{LOCAL}{port}");
                return Self { api: url.clone(), web: url, only_https: false };
            }
        }
        Self {
            api: "https://api.github.com".to_owned(),
            web: "https://github.com".to_owned(),
            only_https: true,
        }
    }

    fn check_url(&self) -> String {
        format!("{}/repos/llmMesh/llm-mesh/releases/latest", self.api.trim_end_matches('/'))
    }

    fn download_url(&self, program: Program, version: Version) -> String {
        format!(
            "{}/llmMesh/llm-mesh/releases/download/v{version}/{}",
            self.web.trim_end_matches('/'),
            asset_name(program, version)
        )
    }
}

/// `rustls` with its `ring` provider: no provider is installed for the whole process, for libp2p
/// has its own. The certificates are the system's, so a virus scanner that reads HTTPS is seen.
#[allow(deprecated)] // The ring provider has no post-quantum algorithms; that is the one chosen here.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn tls() -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

/// The proxy set in Windows, except for a stand-in on this machine. `ureq` reads variables such
/// as `HTTPS_PROXY` before the setting in Windows, and does not understand one proxy for each
/// protocol (`http=a:1;https=b:2`). That is a known limit.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn proxy(where_to: &Where) -> Option<Proxy> {
    if where_to.only_https { Proxy::try_from_env() } else { None }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn check_agent(where_to: &Where) -> Agent {
    Agent::config_builder()
        .https_only(where_to.only_https)
        .proxy(proxy(where_to))
        .user_agent(USER_AGENT)
        .accept("")
        .accept_encoding("")
        .tls_config(tls())
        .timeout_global(Some(CHECK_TOTAL))
        .build()
        .new_agent()
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn download_agent(where_to: &Where, silent: Duration) -> Agent {
    Agent::config_builder()
        .https_only(where_to.only_https)
        .proxy(proxy(where_to))
        .user_agent(USER_AGENT)
        .accept("")
        .accept_encoding("")
        .tls_config(tls())
        .max_redirects(10)
        .timeout_connect(Some(silent))
        .timeout_recv_response(Some(silent))
        .timeout_per_read(Some(silent))
        .build()
        .new_agent()
}

/// Asks GitHub for the latest release and says whether it is newer than `running`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) fn check(
    where_to: &Where,
    running: Version,
    program: Program,
) -> Result<Option<Release>, CouldNotAsk> {
    let mut answer = match check_agent(where_to).get(where_to.check_url()).call() {
        Ok(answer) => answer,
        Err(error) => {
            log(format_args!("update: the check failed: {error}"));
            return Err(CouldNotAsk);
        }
    };
    if answer.status() != 200 {
        log(format_args!("update: the check got {}", answer.status()));
        return Err(CouldNotAsk);
    }
    let body = match answer
        .body_mut()
        .with_config()
        .limit(CHECK_LIMIT)
        .read_to_vec()
    {
        Ok(body) => body,
        Err(error) => {
            log(format_args!("update: the answer could not be read: {error}"));
            return Err(CouldNotAsk);
        }
    };
    // A page that is not JSON is a login page or the like, not an answer about releases.
    if serde_json::from_slice::<serde_json::Value>(&body).is_err() {
        log(format_args!("update: the answer is not JSON"));
        return Err(CouldNotAsk);
    }
    Ok(release::newer(&body, running, program))
}

/// Reads the archive of `release` into memory, and tells `progress` each percent that is higher
/// than the one before. `silent` is how long without a byte is too long. `go_on` is looked at
/// between reads; when it says no, the download stops and drops the connection.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub(crate) fn download(
    where_to: &Where,
    release: &Release,
    program: Program,
    silent: Duration,
    go_on: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u8),
) -> Result<Vec<u8>, UpdateProblem> {
    if !go_on() {
        return Err(UpdateProblem::NoConnection);
    }
    let url = where_to.download_url(program, release.version);
    let response = match download_agent(where_to, silent).get(&url).call() {
        Ok(response) => response,
        Err(error) => {
            log(format_args!("update: the download could not start: {error}"));
            return Err(UpdateProblem::NoConnection);
        }
    };
    if response.status() != 200 {
        log(format_args!("update: the download got {}", response.status()));
        return Err(UpdateProblem::NoConnection);
    }
    if let Some(announced) = response.body().content_length() {
        if announced != release.size {
            log(format_args!(
                "update: the download announces {announced} bytes, the release has {}",
                release.size
            ));
            return Err(UpdateProblem::BadDownload);
        }
    }
    let mut reader = response.into_body().into_reader();
    let mut bytes = Vec::with_capacity(release.size.min(MOST_RESERVED) as usize);
    let mut last_percent: u8 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        if !go_on() {
            return Err(UpdateProblem::NoConnection);
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                if bytes.len() as u64 != release.size {
                    log(format_args!(
                        "update: the download ended at {} of {} bytes",
                        bytes.len(),
                        release.size
                    ));
                    return Err(UpdateProblem::NoConnection);
                }
                let percent = percent_of(bytes.len() as u64, release.size);
                if percent > last_percent {
                    progress(percent);
                }
                return Ok(bytes);
            }
            Ok(read) => {
                if bytes.len() as u64 + read as u64 > release.size {
                    log(format_args!(
                        "update: the download has more than the {} bytes announced",
                        release.size
                    ));
                    return Err(UpdateProblem::BadDownload);
                }
                bytes.extend_from_slice(&buf[..read]);
                let percent = percent_of(bytes.len() as u64, release.size);
                if percent > last_percent {
                    last_percent = percent;
                    progress(percent);
                }
                if !go_on() {
                    return Err(UpdateProblem::NoConnection);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                log(format_args!("update: the download broke off: {error}"));
                return Err(UpdateProblem::NoConnection);
            }
        }
    }
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn percent_of(received: u64, total: u64) -> u8 {
    if total == 0 {
        return 100;
    }
    ((received as u128 * 100) / total as u128).min(100) as u8
}

#[cfg(test)]
pub(crate) mod server {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::Where;

    /// A request as the stand-in got it.
    #[derive(Clone, Debug)]
    pub(crate) struct Got {
        pub(crate) path: String,
        pub(crate) headers: Vec<(String, String)>,
    }

    impl Got {
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    #[derive(Default)]
    struct Record {
        got: Mutex<Vec<Got>>,
        stop: AtomicBool,
        next: AtomicUsize,
    }

    /// A small HTTP server on 127.0.0.1 that gives each request to the test.
    pub(crate) struct StandIn {
        place: SocketAddr,
        record: Arc<Record>,
    }

    impl StandIn {
        /// `script` gets the path, the stream to answer on, and the number of the request.
        pub(crate) fn start(
            script: impl Fn(&str, &mut TcpStream, usize) + Send + Sync + 'static,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let place = listener.local_addr().unwrap();
            let record = Arc::new(Record::default());
            let shared = record.clone();
            let script = Arc::new(script);
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if shared.stop.load(SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { break };
                    let record = shared.clone();
                    let script = script.clone();
                    thread::spawn(move || serve(stream, &record, &*script));
                }
            });
            Self { place, record }
        }

        pub(crate) fn base(&self) -> String {
            format!("http://127.0.0.1:{}", self.place.port())
        }

        pub(crate) fn where_at(&self) -> Where {
            Where::from_built(Some(&self.base()))
        }

        pub(crate) fn got(&self) -> Vec<Got> {
            self.record.got.lock().unwrap().clone()
        }

        pub(crate) fn count(&self) -> usize {
            self.record.got.lock().unwrap().len()
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            self.record.stop.store(true, SeqCst);
            let _ = TcpStream::connect(self.place);
        }
    }

    fn serve(mut stream: TcpStream, record: &Record, script: &dyn Fn(&str, &mut TcpStream, usize)) {
        let Ok(clone) = stream.try_clone() else { return };
        let mut lines = BufReader::new(clone).lines();
        let Some(Ok(first)) = lines.next() else { return };
        let path = first.split_whitespace().nth(1).unwrap_or("").to_owned();
        let mut headers = Vec::new();
        for line in lines {
            let Ok(line) = line else { break };
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_owned(), value.trim().to_owned()));
            }
        }
        let index = record.next.fetch_add(1, SeqCst);
        record.got.lock().unwrap().push(Got { path: path.clone(), headers });
        script(&path, &mut stream, index);
    }

    /// Answers with a status, more head lines, and a body, and closes the connection.
    pub(crate) fn respond(stream: &mut TcpStream, status: u16, extra: &str, body: &[u8]) {
        let head = format!(
            "HTTP/1.1 {status} Here\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::server::{self, StandIn};
    use super::*;

    const REAL: &[u8] = include_bytes!("testdata/release.json");
    const CHECK_PATH: &str = "/repos/llmMesh/llm-mesh/releases/latest";

    fn version(major: u32, minor: u32, patch: u32) -> Version {
        Version { major, minor, patch }
    }

    fn release_of(size: u64) -> Release {
        Release { version: version(0, 0, 1), size, sha256: [0u8; 32] }
    }

    #[test]
    fn the_check_asks_githubs_path_with_the_user_agent_and_nothing_else() {
        let stand_in = StandIn::start(|_, stream, _| server::respond(stream, 200, "", REAL));
        let got = check(&stand_in.where_at(), version(0, 0, 9), Program::Window);
        assert_eq!(got.map(|release| release.map(|release| release.version)), Ok(Some(version(0, 1, 0))));
        let requests = stand_in.got();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, CHECK_PATH);
        assert_eq!(requests[0].header("user-agent"), Some("llm-mesh"));
        assert_eq!(
            requests[0].header("host"),
            Some(stand_in.base().trim_start_matches("http://"))
        );
        for (name, _) in &requests[0].headers {
            let name = name.to_ascii_lowercase();
            assert!(
                matches!(name.as_str(), "host" | "user-agent"),
                "a header that tells something: {name}"
            );
        }
    }

    #[test]
    fn a_newer_release_in_the_answer_is_given() {
        let stand_in = StandIn::start(|_, stream, _| server::respond(stream, 200, "", REAL));
        let release = check(&stand_in.where_at(), version(0, 0, 9), Program::Window)
            .unwrap()
            .unwrap();
        assert_eq!(release.version, version(0, 1, 0));
        assert_eq!(release.size, 15_245_937);
        assert_eq!(release.sha256[0], 0x42);
        assert_eq!(release.sha256[31], 0x3e);
    }

    #[test]
    fn a_release_that_is_not_newer_is_none() {
        let stand_in = StandIn::start(|_, stream, _| server::respond(stream, 200, "", REAL));
        assert_eq!(check(&stand_in.where_at(), version(0, 1, 0), Program::Window), Ok(None));
        assert_eq!(check(&stand_in.where_at(), version(0, 2, 0), Program::Window), Ok(None));
    }

    #[test]
    fn an_answer_that_is_not_json_is_could_not_ask() {
        let page = b"<!doctype html><html><body>Sign in</body></html>";
        let stand_in = StandIn::start(move |_, stream, _| server::respond(stream, 200, "", page));
        assert_eq!(
            check(&stand_in.where_at(), version(0, 0, 9), Program::Window),
            Err(CouldNotAsk)
        );
    }

    #[test]
    fn githubs_refusals_are_could_not_ask() {
        for status in [403, 404, 429, 500] {
            let stand_in = StandIn::start(move |_, stream, _| {
                server::respond(stream, status, "", br#"{"message":"no"}"#);
            });
            assert_eq!(
                check(&stand_in.where_at(), version(0, 0, 9), Program::Window),
                Err(CouldNotAsk),
                "status {status}"
            );
        }
    }

    #[test]
    fn an_answer_over_one_megabyte_is_could_not_ask() {
        assert_eq!(CHECK_LIMIT, 1024 * 1024);
        // A real answer, padded with spaces so that it would be read if there were no limit.
        let mut body = REAL.to_vec();
        body.resize(CHECK_LIMIT as usize + 1, b' ');
        let stand_in = StandIn::start(move |_, stream, _| server::respond(stream, 200, "", &body));
        assert_eq!(
            check(&stand_in.where_at(), version(0, 0, 9), Program::Window),
            Err(CouldNotAsk)
        );
    }

    #[test]
    fn a_closed_port_is_could_not_ask() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let where_to = Where::from_built(Some(&format!("http://127.0.0.1:{port}")));
        assert_eq!(check(&where_to, version(0, 0, 9), Program::Window), Err(CouldNotAsk));
    }

    #[test]
    fn only_https_unless_the_address_was_built_in() {
        let github = Where::from_built(None);
        assert_eq!(github.api, "https://api.github.com");
        assert_eq!(github.web, "https://github.com");
        assert!(github.only_https);

        for other in [
            "http://example.com",
            "https://127.0.0.1:5000",
            "ftp://127.0.0.1:5000",
            "http://127.0.0.1:1@other.host",
            "http://127.0.0.1:",
            "http://127.0.0.1:12x",
            "http://127.0.0.1:12/34",
            "http://127.0.0.1:1234//",
        ] {
            let where_to = Where::from_built(Some(other));
            assert_eq!(where_to.api, "https://api.github.com", "{other}");
            assert_eq!(where_to.web, "https://github.com", "{other}");
            assert!(where_to.only_https, "{other}");
        }

        for url in ["http://127.0.0.1:4567", "http://127.0.0.1:4567/"] {
            let local = Where::from_built(Some(url));
            assert_eq!(local.api, "http://127.0.0.1:4567", "{url}");
            assert_eq!(local.web, "http://127.0.0.1:4567", "{url}");
            assert!(!local.only_https, "{url}");
        }

        let built = option_env!("LLM_MESH_UPDATE_URL");
        let now = where_to_ask();
        let is_local = built.is_some_and(|url| {
            let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or("");
            let port = rest.strip_suffix('/').unwrap_or(rest);
            !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
        });
        if is_local {
            assert!(!now.only_https);
            assert!(now.api.starts_with("http://127.0.0.1:"), "{}", now.api);
            assert_eq!(now.api, now.web);
        } else {
            assert_eq!(now.api, "https://api.github.com");
            assert_eq!(now.web, "https://github.com");
            assert!(now.only_https);
        }
    }

    #[test]
    fn only_https_refuses_a_plain_address_before_any_request() {
        let stand_in = StandIn::start(|_, stream, _| server::respond(stream, 200, "", REAL));
        let mut where_to = stand_in.where_at();
        where_to.only_https = true;
        assert_eq!(check(&where_to, version(0, 0, 9), Program::Window), Err(CouldNotAsk));
        let go_on = || true;
        let got = download(
            &where_to,
            &release_of(10),
            Program::Window,
            Duration::from_secs(2),
            &go_on,
            &mut |_: u8| {},
        );
        assert!(got.is_err(), "{got:?}");
        assert_eq!(stand_in.count(), 0, "a plain-HTTP request was made");
    }

    #[test]
    fn percent_rises_to_one_hundred_and_never_repeats() {
        let body: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        let sent = body.clone();
        let stand_in = StandIn::start(move |_, stream, _| {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                sent.len()
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            for chunk in sent.chunks(100) {
                if stream.write_all(chunk).is_err() {
                    return;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(30));
            }
        });
        let mut percents = Vec::new();
        let go_on = || true;
        let got = download(
            &stand_in.where_at(),
            &release_of(body.len() as u64),
            Program::Window,
            Duration::from_secs(5),
            &go_on,
            &mut |percent| percents.push(percent),
        )
        .unwrap();
        assert_eq!(got, body);
        assert_eq!(percents.last(), Some(&100));
        assert!(percents.len() > 1, "{percents:?}");
        assert!(percents.windows(2).all(|pair| pair[0] < pair[1]), "{percents:?}");
        let requests = stand_in.got();
        assert_eq!(
            requests[0].path,
            "/llmMesh/llm-mesh/releases/download/v0.0.1/llm-mesh-v0.0.1-windows-x64.zip"
        );
        assert_eq!(requests[0].header("user-agent"), Some("llm-mesh"));
    }

    #[test]
    fn the_download_address_names_each_programs_archive() {
        let body = [b'x'; 4];
        let sent = body;
        let stand_in =
            StandIn::start(move |_, stream, _| server::respond(stream, 200, "", &sent));
        let go_on = || true;
        download(
            &stand_in.where_at(),
            &release_of(body.len() as u64),
            Program::Server,
            Duration::from_secs(5),
            &go_on,
            &mut |_: u8| {},
        )
        .unwrap();
        let expected = if cfg!(target_os = "windows") {
            "llm-mesh-server-v0.0.1-windows-x64.zip"
        } else {
            "llm-mesh-server-v0.0.1-linux-x64.tar.gz"
        };
        assert_eq!(
            stand_in.got()[0].path,
            format!("/llmMesh/llm-mesh/releases/download/v0.0.1/{expected}")
        );
    }

    #[test]
    fn a_newer_server_release_in_the_answer_is_given() {
        let mut value: serde_json::Value = serde_json::from_slice(REAL).unwrap();
        value["assets"][0]["name"] = serde_json::json!(asset_name(
            Program::Server,
            version(0, 1, 0)
        ));
        let body = serde_json::to_vec(&value).unwrap();
        let stand_in = StandIn::start(move |_, stream, _| server::respond(stream, 200, "", &body));
        let release = check(&stand_in.where_at(), version(0, 0, 9), Program::Server)
            .unwrap()
            .unwrap();
        assert_eq!(release.version, version(0, 1, 0));
    }

    #[test]
    fn a_content_length_that_is_not_the_release_size_is_a_bad_download() {
        for length in [99usize, 101] {
            let stand_in = StandIn::start(move |_, stream, _| {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&vec![b'x'; length]);
                let _ = stream.flush();
                thread::sleep(Duration::from_secs(3));
            });
            let go_on = || true;
            let started = Instant::now();
            let got = download(
                &stand_in.where_at(),
                &release_of(100),
                Program::Window,
                Duration::from_secs(2),
                &go_on,
                &mut |_: u8| {},
            );
            assert_eq!(got, Err(UpdateProblem::BadDownload), "length {length}");
            assert!(started.elapsed() < Duration::from_secs(1), "length {length}: {:?}", started.elapsed());
        }
    }

    #[test]
    fn more_bytes_than_announced_without_a_length_is_a_bad_download_without_reading_on() {
        let stand_in = StandIn::start(|_, stream, _| {
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&vec![b'x'; 101]);
            let _ = stream.flush();
            thread::sleep(Duration::from_secs(3));
        });
        let go_on = || true;
        let started = Instant::now();
        let got = download(
            &stand_in.where_at(),
            &release_of(100),
            Program::Window,
            Duration::from_secs(2),
            &go_on,
            &mut |_: u8| {},
        );
        assert_eq!(got, Err(UpdateProblem::BadDownload));
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[test]
    fn a_broken_off_download_is_no_connection() {
        let go_on = || true;
        for head in [
            "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n",
        ] {
            let stand_in = StandIn::start(move |_, stream, _| {
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&[b'x'; 400]);
                let _ = stream.flush();
            });
            let started = Instant::now();
            let got = download(
                &stand_in.where_at(),
                &release_of(1000),
                Program::Window,
                Duration::from_secs(5),
                &go_on,
                &mut |_: u8| {},
            );
            assert_eq!(got, Err(UpdateProblem::NoConnection), "{head:?}");
            assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        }
    }

    #[test]
    fn a_download_silent_for_longer_than_the_limit_is_no_connection() {
        let stand_in = StandIn::start(|_, stream, _| {
            let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&[b'x'; 10]);
            let _ = stream.flush();
            thread::sleep(Duration::from_secs(3));
        });
        let limit = Duration::from_millis(300);
        let go_on = || true;
        let started = Instant::now();
        let got = download(
            &stand_in.where_at(),
            &release_of(1000),
            Program::Window,
            limit,
            &go_on,
            &mut |_: u8| {},
        );
        assert_eq!(got, Err(UpdateProblem::NoConnection));
        let took = started.elapsed();
        assert!(took >= limit / 2, "{took:?}");
        assert!(took < Duration::from_secs(3), "{took:?}");
    }
}
