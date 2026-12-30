//! The named pipe a command asks the server on.

use std::ffi::c_void;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use windows_sys::Win32::Foundation::{HLOCAL, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};

use super::{
    Answer, NotSent, READ_WAIT, Reply, Request, Said, parse_reply, parse_request, reply_line,
    request_line, take_line,
};
use crate::server::rights;

/// Where the pipe's name is, in the settings folder.
const CONTROL_FILE: &str = "control.json";
/// What the pipe's name begins with.
const PREFIX: &str = "llm-mesh-";
const SYSTEM_SID: &str = "S-1-5-18";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";
const SERVICE_ACCOUNT: &str = "NT SERVICE\\LlmMeshServer";
/// `ERROR_PIPE_BUSY`, while the next instance is not made yet.
const BUSY: i32 = 231;
/// How long held connections may take to finish when the listener is dropped.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
/// How long between attempts to make a pipe instance that failed.
const RETRY_WAIT: Duration = Duration::from_secs(1);
/// How long to wait for the client to close its end after a reply is written.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// What `control.json` holds.
#[derive(Serialize, Deserialize)]
struct Where {
    pipe: String,
}

/// Counts the pipe instances of this server that are still open.
struct Live(Arc<AtomicUsize>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A pipe instance that is counted while it lives.
struct Pipe {
    inner: NamedPipeServer,
    _live: Live,
}

impl Pipe {
    fn new(inner: NamedPipeServer, live: &Arc<AtomicUsize>) -> Self {
        live.fetch_add(1, Ordering::SeqCst);
        Self { inner, _live: Live(Arc::clone(live)) }
    }
}

/// The connections whose request was read, while the listener is dropped.
struct Active {
    count: AtomicUsize,
    done: Notify,
}

impl Active {
    fn new() -> Self {
        Self { count: AtomicUsize::new(0), done: Notify::new() }
    }
}

struct ActiveGuard(Arc<Active>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if self.0.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.done.notify_one();
        }
    }
}

/// Listens until dropped; dropping closes the pipe and removes `control.json`.
pub struct Listening {
    dir: PathBuf,
    stop: Option<watch::Sender<bool>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        let _ = fs::remove_file(self.dir.join(CONTROL_FILE));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Listens for commands in `dir`; `user` is the SID of the account that installed the service.
pub fn listen(
    dir: &Path,
    user: Option<&str>,
    answer: Arc<dyn Answer>,
) -> io::Result<Listening> {
    let dir_path = dir.to_path_buf();
    let user = user.map(str::to_owned);
    let (stop_tx, stop_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<io::Result<()>>();
    let thread = thread::Builder::new().name("control".into()).spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        let live = Arc::new(AtomicUsize::new(0));
        let setup = (|| -> io::Result<(Pipe, String, String)> {
            let name = new_pipe_name()?;
            let sddl = pipe_sddl(user.as_deref())?;
            let first = {
                let _enter = runtime.enter();
                Pipe::new(create_pipe(&name, &sddl, true)?, &live)
            };
            write_control(&dir_path, &name)?;
            Ok((first, name, sddl))
        })();
        let (first, name, sddl) = match setup {
            Ok(setup) => {
                let _ = ready_tx.send(Ok(()));
                setup
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        let active = Arc::new(Active::new());
        if let Err(e) = runtime.block_on(accept(first, name, sddl, answer, stop_rx, active, live)) {
            eprintln!("control: {e}");
        }
        runtime.shutdown_timeout(Duration::ZERO);
    })?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Listening {
            dir: dir.to_path_buf(),
            stop: Some(stop_tx),
            thread: Some(thread),
        }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(io::Error::other("the control channel did not start"))
        }
    }
}

/// Takes connections, replacing each pipe instance before serving it, and keeps listening.
async fn accept(
    first: Pipe,
    name: String,
    sddl: String,
    answer: Arc<dyn Answer>,
    mut stop: watch::Receiver<bool>,
    active: Arc<Active>,
    live: Arc<AtomicUsize>,
) -> io::Result<()> {
    let mut said = Said::new();
    let mut server = Some(first);
    loop {
        if *stop.borrow() {
            break;
        }
        let Some(current) = server.as_mut() else {
            match instance_again(&name, &sddl, &mut stop, &live, &mut said).await {
                Some(next) => server = Some(next),
                None => break,
            }
            continue;
        };
        let connected = tokio::select! {
            result = current.inner.connect() => result,
            _ = wait_stopped(&mut stop) => break,
        };
        match connected {
            Err(e) => {
                said.say("cannot accept", &e);
                let first = live.load(Ordering::SeqCst) == 0;
                match create_pipe(&name, &sddl, first) {
                    Ok(fresh) => {
                        let fresh = Pipe::new(fresh, &live);
                        server = Some(fresh);
                    }
                    Err(new_error) => {
                        said.say("cannot make a pipe instance", &new_error);
                        server = None;
                        match instance_again(&name, &sddl, &mut stop, &live, &mut said).await {
                            Some(next) => server = Some(next),
                            None => break,
                        }
                    }
                }
                continue;
            }
            Ok(()) => {}
        }
        if *stop.borrow() {
            break;
        }
        let Some(present) = server.take() else { break };
        let stop_for_client = stop.clone();
        let active_for_client = Arc::clone(&active);
        let answer_for_client = Arc::clone(&answer);
        match create_pipe(&name, &sddl, false) {
            Ok(next) => {
                let next = Pipe::new(next, &live);
                let _ = tokio::spawn(serve(
                    present,
                    answer_for_client,
                    stop_for_client,
                    active_for_client,
                ));
                server = Some(next);
            }
            Err(e) => {
                said.say("cannot make the next pipe instance", &e);
                let _ = tokio::spawn(serve(
                    present,
                    answer_for_client,
                    stop_for_client,
                    active_for_client,
                ));
                match instance_again(&name, &sddl, &mut stop, &live, &mut said).await {
                    Some(next) => server = Some(next),
                    None => break,
                }
            }
        }
    }
    drop(server);
    let until = tokio::time::Instant::now() + SHUTDOWN_WAIT;
    loop {
        if active.count.load(Ordering::SeqCst) == 0 {
            break;
        }
        let notified = active.done.notified();
        if active.count.load(Ordering::SeqCst) == 0 {
            break;
        }
        if tokio::time::timeout_at(until, notified).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// Makes another pipe instance every second until it works or `stop` comes.
async fn instance_again(
    name: &str,
    sddl: &str,
    stop: &mut watch::Receiver<bool>,
    live: &Arc<AtomicUsize>,
    said: &mut Said,
) -> Option<Pipe> {
    loop {
        if wait_or_stop(RETRY_WAIT, stop).await {
            return None;
        }
        let first = live.load(Ordering::SeqCst) == 0;
        match create_pipe(name, sddl, first) {
            Ok(server) => return Some(Pipe::new(server, live)),
            Err(e) => said.say("cannot make a pipe instance", &e),
        }
    }
}

async fn wait_stopped(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow() {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_or_stop(duration: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    if *stop.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(duration) => *stop.borrow(),
        changed = stop.changed() => changed.is_err() || *stop.borrow(),
    }
}

async fn serve(
    mut pipe: Pipe,
    answer: Arc<dyn Answer>,
    mut stop: watch::Receiver<bool>,
    active: Arc<Active>,
) {
    if *stop.borrow() {
        return;
    }
    let line = tokio::select! {
        result = timeout(READ_WAIT, read_line(&mut pipe.inner)) => match result {
            Ok(Ok(Some(line))) => line,
            _ => return,
        },
        _ = wait_stopped(&mut stop) => return,
    };
    let Some(request) = parse_request(&line) else { return };
    active.count.fetch_add(1, Ordering::SeqCst);
    let _guard = ActiveGuard(Arc::clone(&active));
    let reply = match tokio::task::spawn_blocking(move || answer.answer(request)).await {
        Ok(reply) => reply,
        Err(_) => return,
    };
    let Some(line) = reply_line(&reply) else { return };
    match timeout(READ_WAIT, pipe.inner.write_all(&line)).await {
        Ok(Ok(())) => {}
        _ => return,
    }
    wait_for_close(&mut pipe.inner).await;
}

/// Waits until the client has closed its end, or ten seconds have passed.
async fn wait_for_close(pipe: &mut NamedPipeServer) {
    let _ = timeout(CLOSE_WAIT, async {
        let mut chunk = [0u8; 256];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
}

/// One JSON line; `None` when the connection ends or it is too long.
async fn read_line<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        match take_line(&mut line, &chunk[..n]) {
            Ok(Some(line)) => return Ok(Some(line)),
            Ok(None) => {}
            Err(()) => return Ok(None),
        }
    }
}

/// Sends a command to the server in `dir` and waits for its answer.
pub fn send(dir: &Path, request: &Request, within: Duration) -> Result<Reply, NotSent> {
    let Some(line) = request_line(request) else { return Err(NotSent::NoAnswer) };
    let name = read_control(dir)?;
    let path = pipe_path(&name);
    if within.is_zero() {
        return Err(NotSent::NoAnswer);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| NotSent::NoAnswer)?;
    runtime.block_on(async {
        timeout(within, exchange(&path, &line))
            .await
            .unwrap_or(Err(NotSent::NoAnswer))
    })
}

async fn exchange(path: &str, line: &[u8]) -> Result<Reply, NotSent> {
    let allowed = allowed_owners().map_err(|_| NotSent::NobodyThere)?;
    let mut options = ClientOptions::new();
    let qos = windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION
        | windows_sys::Win32::Storage::FileSystem::SECURITY_SQOS_PRESENT;
    options.security_qos_flags(qos as u32);
    let mut client = loop {
        match options.open(path) {
            Ok(client) => break client,
            Err(e) if e.raw_os_error() == Some(BUSY) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return Err(NotSent::NotAllowed);
            }
            Err(_) => return Err(NotSent::NobodyThere),
        }
    };
    if !owner_is_allowed(client.as_raw_handle() as HANDLE, &allowed) {
        return Err(NotSent::NobodyThere);
    }
    client.write_all(line).await.map_err(|_| NotSent::NoAnswer)?;
    match read_line(&mut client).await {
        Ok(Some(line)) => parse_reply(&line).ok_or(NotSent::NoAnswer),
        _ => Err(NotSent::NoAnswer),
    }
}

/// The accounts that may own the control pipe: this one, SYSTEM, administrators and the
/// service's own account when it exists.
fn allowed_owners() -> io::Result<Vec<String>> {
    let mut owners = vec![
        SYSTEM_SID.to_owned(),
        ADMINISTRATORS_SID.to_owned(),
        rights::current_user_sid()?,
    ];
    if let Ok(service) = rights::account_sid(SERVICE_ACCOUNT) {
        owners.push(service);
    }
    Ok(owners)
}

/// Whether the pipe behind `handle` belongs to one of the accounts whose SIDs are in `allowed`.
fn owner_is_allowed(handle: HANDLE, allowed: &[String]) -> bool {
    let mut owner: PSID = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the handle is live, and the descriptor is freed below.
    let code = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 || owner.is_null() || descriptor.is_null() {
        if !descriptor.is_null() {
            // SAFETY: the descriptor came from GetSecurityInfo.
            unsafe { LocalFree(descriptor as HLOCAL) };
        }
        return false;
    }
    let mut text: windows_sys::core::PWSTR = ptr::null_mut();
    // SAFETY: the owner SID belongs to the live descriptor; the text is freed below.
    let made = unsafe { ConvertSidToStringSidW(owner, &mut text) };
    let result = if made == 0 {
        false
    } else {
        // SAFETY: the system returned a NUL-terminated string in `text`.
        let sid = unsafe {
            let mut length = 0usize;
            while *text.add(length) != 0 {
                length += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text as HLOCAL);
            sid
        };
        allowed.iter().any(|one| one.eq_ignore_ascii_case(&sid))
    };
    // SAFETY: the descriptor came from GetSecurityInfo.
    unsafe { LocalFree(descriptor as HLOCAL) };
    result
}

fn read_control(dir: &Path) -> Result<String, NotSent> {
    let bytes = match fs::read(dir.join(CONTROL_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            return Err(NotSent::NotAllowed);
        }
        Err(_) => return Err(NotSent::NobodyThere),
    };
    let control: Where = serde_json::from_slice(&bytes).map_err(|_| NotSent::NobodyThere)?;
    if !valid_name(&control.pipe) {
        return Err(NotSent::NobodyThere);
    }
    Ok(control.pipe)
}

fn valid_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn new_pipe_name() -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let mut name = String::from(PREFIX);
    for byte in bytes {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(name)
}

fn pipe_path(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// Writes `control.json` whole, then renames it into place.
fn write_control(dir: &Path, name: &str) -> io::Result<()> {
    let bytes = serde_json::to_vec(&Where { pipe: name.to_owned() }).map_err(io::Error::other)?;
    let part = dir.join(format!("{CONTROL_FILE}.tmp"));
    fs::write(&part, &bytes)?;
    if let Err(e) = fs::rename(&part, dir.join(CONTROL_FILE)) {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    Ok(())
}

/// The rights of the pipe: SYSTEM, administrators, this user and `user` if given.
fn pipe_sddl(user: Option<&str>) -> io::Result<String> {
    let me = rights::current_user_sid()?;
    let mut sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{me})");
    if let Some(user) = user {
        if !valid_user_sid(user) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "The user is not a SID."));
        }
        if user != me {
            sddl.push_str(&format!("(A;;GA;;;{user})"));
        }
    }
    Ok(sddl)
}

fn valid_user_sid(user: &str) -> bool {
    let Some(rest) = user.strip_prefix("S-1-") else { return false };
    if rest.is_empty() {
        return false;
    }
    let mut digits = false;
    for byte in rest.bytes() {
        if byte.is_ascii_digit() {
            digits = true;
        } else if byte == b'-' {
            if !digits {
                return false;
            }
            digits = false;
        } else {
            return false;
        }
    }
    digits
}

fn create_pipe(name: &str, sddl: &str, first: bool) -> io::Result<NamedPipeServer> {
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

    let descriptor = rights::Descriptor::from_sddl(sddl)?;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.raw(),
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: `attributes` holds a valid descriptor for the duration of the call.
    unsafe {
        options.create_with_security_attributes_raw(
            pipe_path(name),
            &mut attributes as *mut SECURITY_ATTRIBUTES as *mut c_void,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsRawHandle;

    use tempfile::tempdir;
    use tokio::net::windows::named_pipe::NamedPipeClient;

    use super::*;

    struct Fine;

    impl Answer for Fine {
        fn answer(&self, _request: Request) -> Reply {
            Reply { code: 0, out: "ok".to_owned(), err: String::new() }
        }
    }

    fn ok_answer() -> Arc<dyn Answer> {
        Arc::new(Fine)
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    async fn open_pipe(path: &str) -> NamedPipeClient {
        loop {
            match ClientOptions::new().open(path) {
                Ok(client) => return client,
                Err(e) if e.raw_os_error() == Some(BUSY) => {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                Err(e) => panic!("cannot open the control pipe: {e}"),
            }
        }
    }

    #[test]
    fn the_pipe_has_a_random_name() {
        let temp = tempdir().unwrap();
        let _listening = listen(temp.path(), None, ok_answer()).unwrap();
        let name = read_control(temp.path()).unwrap();
        assert!(valid_name(&name), "{name}");
        assert!(name.starts_with(PREFIX), "{name}");
        assert!(!temp.path().join("control.json.tmp").exists());
    }

    #[test]
    fn a_user_must_be_a_sid() {
        for bad in ["WD", "S-1-5-21-1)(A;;GA;;;WD", "", "S-1-", "S-1-5-", "S-1--5", "s-1-5"] {
            let error = pipe_sddl(Some(bad)).expect_err(bad);
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{bad}");
        }
        let good = "S-1-5-21-1-2-3-1001";
        let sddl = pipe_sddl(Some(good)).unwrap();
        assert!(sddl.contains(&format!(";;;{good})")), "{sddl}");
        assert!(pipe_sddl(None).is_ok());
    }

    #[test]
    fn the_rights_read_back() {
        use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
            SE_KERNEL_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let temp = tempdir().unwrap();
        let other = "S-1-5-21-1-2-3-1001";
        let me = rights::as_read_back(&rights::current_user_sid().unwrap());
        let _listening = listen(temp.path(), Some(other), ok_answer()).unwrap();
        let path = pipe_path(&read_control(temp.path()).unwrap());
        let rt = runtime();
        let client = rt.block_on(async { ClientOptions::new().open(&path).unwrap() });
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the handle is live, and the descriptor is freed below.
        let code = unsafe {
            GetSecurityInfo(
                client.as_raw_handle() as _,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(code, 0);
        let mut text_ptr: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: `descriptor` is valid; `text_ptr` is freed below.
        let made = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                1,
                DACL_SECURITY_INFORMATION,
                &mut text_ptr,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(made, 0);
        let mut length = 0usize;
        // SAFETY: the system returned a NUL-terminated string in `text_ptr`.
        let text = unsafe {
            while *text_ptr.add(length) != 0 {
                length += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(text_ptr, length));
            LocalFree(descriptor as HLOCAL);
            LocalFree(text_ptr as HLOCAL);
            text
        };
        drop(client);
        assert!(text.starts_with("D:P"), "{text}");
        assert_eq!(text.matches("(A;").count(), 4, "{text}");
        assert!(text.contains(";;;SY)"), "{text}");
        assert!(text.contains(";;;BA)"), "{text}");
        assert!(text.contains(&format!(";;;{other})")), "{text}");
        assert!(text.contains(&format!(";;;{me})")), "{text}");
    }

    #[test]
    fn a_pipe_owned_by_another_account_is_not_ours() {
        let temp = tempdir().unwrap();
        let _listening = listen(temp.path(), None, ok_answer()).unwrap();
        let path = pipe_path(&read_control(temp.path()).unwrap());
        let rt = runtime();
        let client = rt.block_on(async { open_pipe(&path).await });
        let handle = client.as_raw_handle() as HANDLE;
        assert!(owner_is_allowed(handle, &allowed_owners().unwrap()));
        // What an administrator's console makes belongs to all administrators, else to the account.
        let me = owner_is_allowed(handle, &[rights::current_user_sid().unwrap()]);
        let administrators = owner_is_allowed(handle, &[ADMINISTRATORS_SID.to_owned()]);
        assert!(me != administrators);
        assert!(!owner_is_allowed(
            handle,
            &[SYSTEM_SID.to_owned(), "S-1-5-21-1-2-3-1001".to_owned()]
        ));
    }

    #[test]
    fn bad_connections_do_not_stop_the_listening() {
        let temp = tempdir().unwrap();
        let _listening = listen(temp.path(), None, ok_answer()).unwrap();
        let path = pipe_path(&read_control(temp.path()).unwrap());
        let rt = runtime();

        // One that says nothing, kept open while the next is answered.
        let silent = rt.block_on(async { ClientOptions::new().open(&path).unwrap() });
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);
        drop(silent);

        // One that sends 65 KB.
        let mut big = rt.block_on(async { ClientOptions::new().open(&path).unwrap() });
        rt.block_on(async {
            let _ = timeout(Duration::from_secs(2), big.write_all(&vec![b'x'; 65 * 1024]))
                .await;
        });
        drop(big);
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);

        // One that sends no JSON.
        let mut junk = rt.block_on(async { ClientOptions::new().open(&path).unwrap() });
        rt.block_on(async { junk.write_all(b"not json\n").await.unwrap() });
        drop(junk);
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);

        // One that leaves.
        let leaving = rt.block_on(async { ClientOptions::new().open(&path).unwrap() });
        drop(leaving);
        let reply = send(temp.path(), &Request::Status, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.code, 0);
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        #[test]
        fn clients_that_open_and_leave_do_not_end_the_way_in() {
            let temp = tempdir().unwrap();
            let _listening = listen(temp.path(), None, ok_answer()).unwrap();
            let path = pipe_path(&read_control(temp.path()).unwrap());
            let mut workers = Vec::new();
            for _ in 0..4 {
                let path = path.clone();
                workers.push(thread::spawn(move || {
                    let rt = runtime();
                    for _ in 0..50 {
                        rt.block_on(async {
                            let client = open_pipe(&path).await;
                            drop(client);
                        });
                    }
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
            let reply = send(temp.path(), &Request::Status, Duration::from_secs(10)).unwrap();
            assert_eq!(reply.code, 0);
        }
    }
}
