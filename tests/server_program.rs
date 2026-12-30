//! What the server's program does, and what its client does without one.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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
