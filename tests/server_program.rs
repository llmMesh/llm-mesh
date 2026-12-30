//! What the server's program does, and what its client does without one.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::net::TcpStream;
#[cfg(unix)]
use std::sync::{Arc, Condvar, Mutex};

fn server() -> PathBuf {
    std::env::var_os("LLM_MESH_SERVER_PROGRAM")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_llm-mesh-server")))
}

#[test]
fn the_server_says_its_version() {
    for argument in ["--self-check", "version"] {
        let output = Command::new(server()).arg(argument).output().expect("run the server");
        assert_eq!(output.status.code(), Some(0), "{argument}");
        let printed = String::from_utf8_lossy(&output.stdout);
        assert_eq!(printed.trim(), env!("CARGO_PKG_VERSION"), "{argument}");
    }
}

#[test]
fn an_unknown_argument_is_not_repeated() {
    let output = Command::new(server()).arg("xyzzy-secret").output().expect("run the server");
    assert_eq!(output.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("xyzzy-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("xyzzy-secret"));
}

#[test]
fn help_prints_the_table() {
    const TABLE: &str = "\
llm-mesh-server [run]                     runs in the foreground; Ctrl+C stops it
llm-mesh-server status                    endpoint, networks, machines, engines, requests in progress, version
llm-mesh-server stop                      lets the answers in progress finish
llm-mesh-server network list
llm-mesh-server network create NAME       and prints its invitation
llm-mesh-server network join [--name NAME] [--file PATH]
llm-mesh-server network leave NAME
llm-mesh-server network invite NAME       prints the invitation
llm-mesh-server engine list               those used, and those found on this computer
llm-mesh-server engine add ADDRESS [--key | --key-file PATH]
llm-mesh-server engine remove ADDRESS
llm-mesh-server engine key ADDRESS [--key-file PATH]
llm-mesh-server set name NAME
llm-mesh-server set port NUMBER
llm-mesh-server set sharing|router-port|overflow|updates on|off
llm-mesh-server lan on|off|key|new-key
llm-mesh-server service install|remove    Windows only
llm-mesh-server version | help
";
    let output = Command::new(server()).arg("help").output().expect("run the server");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), TABLE);
}

fn assert_invitation_refused(
    args: &[&str],
    cwd: &Path,
    sentence: &str,
    invitation: &str,
    code: &str,
) {
    let output = Command::new(server())
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run the server");
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(sentence), "{args:?}: {stderr}");
    for text in [&*stdout, &*stderr] {
        assert!(!text.contains(invitation), "{args:?}: {text}");
        assert!(!text.contains(code), "{args:?}: {text}");
    }
}

#[test]
fn an_invitation_in_the_wrong_place_is_refused_and_not_repeated() {
    let temp = tempfile::tempdir().unwrap();
    let code = mesh_net::InviteCode::generate().to_string();
    let invitation = format!("Friends: {code}");
    let join =
        "Don't put the invitation on the command line: it stays in the history. Run `network join` and paste it.";
    let elsewhere =
        "An invitation does not belong on the command line. Run `network join` and paste it.";
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (vec![&invitation], elsewhere),
        (vec!["network", &invitation], elsewhere),
        (vec!["network", "create", &invitation], elsewhere),
        (vec!["network", "leave", &invitation], elsewhere),
        (vec!["network", "invite", &invitation], elsewhere),
        (vec!["set", "name", &invitation], elsewhere),
        (vec!["engine", "add", &invitation], elsewhere),
        (vec!["engine", "remove", &invitation], elsewhere),
        (vec!["engine", "key", &invitation], elsewhere),
        (
            vec!["engine", "add", "http://127.0.0.1:11434", "--key-file", &invitation],
            elsewhere,
        ),
        (
            vec!["engine", "key", "http://127.0.0.1:11434", "--key-file", &invitation],
            elsewhere,
        ),
        (vec!["service-run", "--user", &invitation], elsewhere),
        (vec!["network", "join", &invitation], join),
        (vec!["network", "join", "--name", &invitation], join),
        (vec!["network", "join", "--file", &invitation], join),
        (
            vec!["network", "join", "--name", "Friends", "--file", &invitation],
            join,
        ),
        (vec!["network", "join", "--config-dir", &invitation], join),
    ];
    for (args, sentence) in cases {
        assert_invitation_refused(&args, temp.path(), sentence, &invitation, &code);
    }

    // A `--config-dir` holding an invitation is refused before any folder is made.
    let relative = temp.path().join(&invitation);
    assert_invitation_refused(
        &["--config-dir", &invitation],
        temp.path(),
        elsewhere,
        &invitation,
        &code,
    );
    assert!(!relative.exists());

    let folder = temp.path().join(format!("config-{code}"));
    let folder_arg = folder.to_string_lossy().into_owned();
    assert_invitation_refused(
        &["--config-dir", &folder_arg],
        temp.path(),
        elsewhere,
        &invitation,
        &code,
    );
    assert!(!folder.exists());
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[cfg(unix)]
fn settings_with_engine(port: u16, engine_port: u16) -> tempfile::TempDir {
    let temp = settings_with_config(port);
    let path = temp.path().join("config.json");
    let mut config: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["engines"] = serde_json::json!([
        {"address": format!("127.0.0.1:{engine_port}"), "name": "llama.cpp"}
    ]);
    fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    temp
}

#[cfg(unix)]
struct SlowEngine {
    port: u16,
    started: std::sync::mpsc::Receiver<()>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

#[cfg(unix)]
impl SlowEngine {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (started_tx, started) = std::sync::mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let engine_release = release.clone();
        thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(mut stream) = connection else { break };
                let started = started_tx.clone();
                let release = engine_release.clone();
                thread::spawn(move || answer_engine(&mut stream, &started, &release));
            }
        });
        Self { port, started, release }
    }

    fn wait_for_answer(&self) {
        self.started
            .recv_timeout(Duration::from_secs(10))
            .expect("the answer has begun");
    }

    fn let_answer_go(&self) {
        let (lock, changed) = &*self.release;
        *lock.lock().unwrap() = true;
        changed.notify_all();
    }
}

#[cfg(unix)]
fn read_request(stream: &mut TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(std::io::Error::other("closed before the request"));
        }
        buf.extend_from_slice(&chunk[..read]);
        if let Some(at) = buf.windows(4).position(|window| window == b"\r\n\r\n".as_slice()) {
            let head = String::from_utf8_lossy(&buf[..at]).into_owned();
            let first = head.lines().next().unwrap_or("").to_owned();
            let length = head
                .lines()
                .skip(1)
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let total = at + 4 + length;
            while buf.len() < total {
                let read = stream.read(&mut chunk)?;
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
            let body = buf[at + 4..total.min(buf.len())].to_vec();
            return Ok((first, body));
        }
    }
}

#[cfg(unix)]
fn respond(stream: &mut TcpStream, status: &str, extra: &str, body: &str) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

#[cfg(unix)]
fn answer_engine(
    stream: &mut TcpStream,
    started: &std::sync::mpsc::Sender<()>,
    release: &Arc<(Mutex<bool>, Condvar)>,
) {
    let Ok((first, _body)) = read_request(stream) else { return };
    if first.starts_with("GET /v1/models") {
        let body = r#"{"data":[{"id":"fake-model","status":{"value":"loaded"}}]}"#;
        let _ = respond(stream, "200 OK", "Server: llama.cpp\r\n", body);
    } else if first.starts_with("POST /v1/chat/completions") {
        started.send(()).ok();
        let (lock, changed) = &**release;
        let mut go = lock.lock().unwrap();
        while !*go {
            go = changed.wait(go).unwrap();
        }
        let body = r#"{"choices":[{"finish_reason":"stop","index":0,"message":{"role":"assistant","content":"filler words"}}],"object":"chat.completion"}"#;
        let _ = respond(stream, "200 OK", "", body);
    } else {
        let _ = respond(stream, "404 Not Found", "", r#"{"error":"not found"}"#);
    }
}

#[cfg(unix)]
fn chat_once(port: u16) -> std::io::Result<(String, String)> {
    let body = r#"{"model":"fake-model","stream":false,"messages":[{"role":"user","content":"filler"}]}"#;
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, response_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Ok((head.lines().next().unwrap_or("").to_owned(), response_body.to_owned()))
}

#[cfg(unix)]
fn wait_known_engine(dir: &Path, model: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let out = tell(dir, &["engine", "list"]);
        if out.status.code() == Some(0)
            && String::from_utf8_lossy(&out.stdout).contains(model)
        {
            return;
        }
        assert!(Instant::now() < deadline, "the engine was not found: {out:?}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn settings_with_config(port: u16) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let config = serde_json::json!({
        "display_name": "attic",
        "port": port,
        "sharing": true,
        "port_mapping": false,
        "overflow": false,
        "look_for_updates": false,
        "lan": false,
        "engines": [],
    });
    fs::write(temp.path().join("config.json"), serde_json::to_vec_pretty(&config).unwrap())
        .unwrap();
    temp
}

fn tell(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(server())
        .args(args)
        .arg("--config-dir")
        .arg(dir)
        .stdin(Stdio::null())
        .output()
        .expect("run the server's client")
}

fn wait_ready(dir: &Path, port: u16) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let out = tell(dir, &["status"]);
        let text = String::from_utf8_lossy(&out.stdout);
        if out.status.code() == Some(0)
            && text.contains("Server     attic, version")
            && text.contains(&format!("http://127.0.0.1:{port}/v1"))
        {
            return;
        }
        assert!(Instant::now() < deadline, "the server did not become ready: {out:?}");
        thread::sleep(Duration::from_millis(25));
    }
}

struct ServerProcess {
    child: Child,
}

impl ServerProcess {
    fn start(dir: &Path) -> Self {
        let child = Command::new(server())
            .args(["run", "--config-dir"])
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the server");
        Self { child }
    }

    fn wait_exit(&mut self, within: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait for the server") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_real_server_answers_commands_and_stops() {
    let first = free_port();
    let temp = settings_with_config(first);
    let dir = temp.path();
    let mut server_process = ServerProcess::start(dir);
    wait_ready(dir, first);

    let status = tell(dir, &["status"]);
    assert_eq!(status.status.code(), Some(0));
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains(&format!("Server     attic, version {}", env!("CARGO_PKG_VERSION"))));
    assert!(text.contains(&format!("Endpoint   http://127.0.0.1:{first}/v1")));

    let named = tell(dir, &["set", "name", "garret"]);
    assert_eq!(named.status.code(), Some(0), "{named:?}");
    let status = tell(dir, &["status"]);
    assert!(String::from_utf8_lossy(&status.stdout).contains("Server     garret, version"));

    let second = free_port();
    let moved = tell(dir, &["set", "port", &second.to_string()]);
    assert_eq!(moved.status.code(), Some(0), "{moved:?}");
    let status = tell(dir, &["status"]);
    assert!(
        String::from_utf8_lossy(&status.stdout)
            .contains(&format!("Endpoint   http://127.0.0.1:{second}/v1"))
    );

    let lan = tell(dir, &["lan", "on"]);
    assert_eq!(lan.status.code(), Some(0), "{lan:?}");
    let text = String::from_utf8_lossy(&lan.stdout);
    assert!(
        text.contains("http://")
            || text.contains("This computer's address on the LAN is not known now;"),
        "{text}"
    );
    assert!(text.contains(&format!("The computer's firewall may have to let port {second} in.")));
    let key = text
        .lines()
        .find(|line| line.starts_with("sk-"))
        .expect("the key in `lan on`")
        .to_owned();
    let shown = tell(dir, &["lan", "key"]);
    assert_eq!(shown.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&shown.stdout).trim(), key);

    let again = Command::new(server())
        .args(["run", "--config-dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .output()
        .expect("start a second server");
    assert_eq!(again.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(stderr.contains("The server is using these settings."), "{stderr}");

    let mut piped = Command::new(server())
        .args(["status", "--config-dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the status client");
    drop(piped.stdout.take());
    assert_eq!(piped.wait().unwrap().code(), Some(0));

    let still = tell(dir, &["status"]);
    assert_eq!(still.status.code(), Some(0));

    let stopped = tell(dir, &["stop"]);
    assert_eq!(stopped.status.code(), Some(0), "{stopped:?}");
    let exit = server_process.wait_exit(Duration::from_secs(20));
    assert_eq!(exit.and_then(|status| status.code()), Some(0));
}

#[cfg(not(windows))]
#[test]
fn service_commands_say_systemd_does_this_on_linux() {
    let sentence = "On Linux, systemd does this: see llm-mesh-server.service in the archive.";
    for args in [["service", "install"], ["service", "remove"]] {
        let output = Command::new(server()).args(args).output().expect("run the server");
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(sentence), "{args:?}: {err}");
    }
}

#[cfg(windows)]
#[test]
fn service_run_by_hand_says_what_it_is_and_ends_quickly() {
    let started = Instant::now();
    let output = Command::new(server()).arg("service-run").output().expect("run the server");
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("This is for Windows. Use `service install`."), "{err}");
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn a_client_without_a_server_says_so_with_code_3() {
    let temp = tempfile::tempdir().unwrap();
    let out = tell(temp.path(), &["status"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("No server runs with the settings in"), "{err}");
    assert!(err.contains(&temp.path().display().to_string()), "{err}");
}

#[cfg(unix)]
#[test]
fn the_real_server_stops_on_sigterm() {
    let port = free_port();
    let temp = settings_with_config(port);
    let dir = temp.path();
    let mut server_process = ServerProcess::start(dir);
    wait_ready(dir, port);
    let pid = server_process.child.id() as i32;
    // SAFETY: `pid` is this test's own child, which is still running.
    let sent = unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(sent, 0);
    let exit = server_process.wait_exit(Duration::from_secs(20));
    assert_eq!(exit.and_then(|status| status.code()), Some(0));
}

#[cfg(unix)]
#[test]
fn the_real_server_stops_on_sighup() {
    let port = free_port();
    let temp = settings_with_config(port);
    let dir = temp.path();
    let mut server_process = ServerProcess::start(dir);
    wait_ready(dir, port);
    let pid = server_process.child.id() as i32;
    // SAFETY: `pid` is this test's own child, which is still running.
    let sent = unsafe { libc::kill(pid, libc::SIGHUP) };
    assert_eq!(sent, 0);
    let exit = server_process.wait_exit(Duration::from_secs(20));
    assert_eq!(exit.and_then(|status| status.code()), Some(0));
}

#[cfg(unix)]
#[test]
fn two_sighups_during_an_answer_let_it_arrive_whole() {
    let engine = SlowEngine::start();
    let port = free_port();
    let temp = settings_with_engine(port, engine.port);
    let dir = temp.path();
    let mut server_process = ServerProcess::start(dir);
    wait_ready(dir, port);
    wait_known_engine(dir, "fake-model");
    let client = thread::spawn(move || chat_once(port));
    engine.wait_for_answer();
    let pid = server_process.child.id() as i32;
    // SAFETY: `pid` is this test's own child, which is still running.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGHUP) }, 0);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = tell(dir, &["status"]);
        if String::from_utf8_lossy(&status.stdout).contains("Stopping") {
            break;
        }
        assert!(Instant::now() < deadline, "the server did not start stopping: {status:?}");
        thread::sleep(Duration::from_millis(25));
    }
    // SAFETY: `pid` is this test's own child, which is still running.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGHUP) }, 0);
    thread::sleep(Duration::from_millis(300));
    assert!(
        server_process.child.try_wait().unwrap().is_none(),
        "the second SIGHUP cut off the answer"
    );
    engine.let_answer_go();
    let (status, body) = client.join().unwrap().expect("the answer arrived");
    assert!(status.contains(" 200 "), "{status}: {body}");
    assert!(body.contains("filler words"), "{body}");
    let exit = server_process.wait_exit(Duration::from_secs(20));
    assert_eq!(exit.and_then(|status| status.code()), Some(0));
}

#[cfg(unix)]
#[test]
fn the_real_server_keeps_ignoring_sighup_when_it_was_ignored() {
    use std::os::unix::process::CommandExt;

    let port = free_port();
    let temp = settings_with_config(port);
    let dir = temp.path();
    let mut command = Command::new(server());
    command
        .args(["run", "--config-dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `pre_exec` runs the closure in the child between fork and exec, as `nohup` does
    // for SIGHUP; the closure only calls `signal` and returns.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }
    let child = command.spawn().expect("start the server");
    let mut server_process = ServerProcess { child };
    wait_ready(dir, port);
    let pid = server_process.child.id() as i32;
    // SAFETY: `pid` is this test's own child, which is still running.
    let sent = unsafe { libc::kill(pid, libc::SIGHUP) };
    assert_eq!(sent, 0);
    thread::sleep(Duration::from_millis(300));
    assert!(
        server_process.child.try_wait().unwrap().is_none(),
        "SIGHUP ignored at the start still stopped the server"
    );
    let status = tell(dir, &["status"]);
    assert_eq!(status.status.code(), Some(0), "{status:?}");
    assert_eq!(tell(dir, &["stop"]).status.code(), Some(0));
    let exit = server_process.wait_exit(Duration::from_secs(20));
    assert_eq!(exit.and_then(|status| status.code()), Some(0));
}
