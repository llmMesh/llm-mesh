//! Installing and removing the Windows service, and the rights of its folders.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use std::time::{Duration, Instant};

use windows_service::Error as ServiceError;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceState,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE, HANDLE, LocalFree, HLOCAL,
};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, CreateServiceW, OpenSCManagerW, SC_MANAGER_CREATE_SERVICE,
    SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, SERVICE_WIN32_OWN_PROCESS,
};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;

use crate::rights;
use crate::settings_folder as folder;
use super::service_error;
use crate::instance;

/// What Windows' service manager knows this service by.
pub(super) const SERVICE_NAME: &str = "LlmMeshServer";
/// The name the services list shows.
const DISPLAY_NAME: &str = "LLM Mesh server";
/// The account the service runs as.
const ACCOUNT_NAME: &str = "NT SERVICE\\LlmMeshServer";

const SYSTEM_SID: &str = "S-1-5-18";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

/// How long the service has to say that it is running after it is started.
const START_WAIT: Duration = Duration::from_secs(30);
/// How long the service is watched after it says that it runs.
const START_STEADY: Duration = Duration::from_secs(3);
/// How long the service has to run again after a stop that is a hand-over.
const HAND_OVER_WAIT: Duration = Duration::from_secs(90);
/// How long a stop may take, and how long Windows waits for it at shutdown.
pub(super) const SHUTDOWN_WAIT: Duration = Duration::from_secs(150);
/// How often the failure action is repeated: Windows repeats the last action after the list.
const RESTART_DELAY: Duration = Duration::from_secs(5);
const RESTART_ACTIONS: usize = 4;
/// How long removing waits for the service to be gone before it returns.
const REMOVED_WAIT: Duration = Duration::from_secs(5);
/// How often waiting looks again.
const POLL: Duration = Duration::from_millis(100);

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The sentence for a console that is not elevated.
const ADMIN_SENTENCE: &str = "Run this from a console that is run as administrator.";

/// A service that is there, or on its way in or out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    Absent,
    Present,
    Removing,
}

/// What the service is to be created with.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ServiceSpec {
    program: PathBuf,
    args: Vec<OsString>,
}

impl ServiceSpec {
    fn command_line(&self) -> OsString {
        command_line(&self.program, &self.args)
    }
}

/// Why setting the rights failed, and whether any of them were already changed.
#[derive(Debug)]
struct RightsFailure {
    message: String,
    changed: bool,
}

/// The steps of an install, so that their order and the taking back can be tested without a
/// service.
trait Steps {
    fn elevated(&mut self) -> Result<(), String>;
    fn presence(&mut self) -> Result<Presence, String>;
    fn folder_names(&mut self, folder: &Path) -> Result<(), String>;
    fn server_running(&mut self, dir: &Path) -> Result<(), String>;
    fn settings_ready(&mut self, dir: &Path) -> Result<(), String>;
    fn no_links(&mut self, folder: &Path) -> Result<(), String>;
    fn create(&mut self, spec: &ServiceSpec) -> Result<(), String>;
    fn account_sid(&mut self) -> Result<String, String>;
    fn lock_folder(
        &mut self,
        folder: &Path,
        service_sid: &str,
        user_sid: &str,
    ) -> Result<(), RightsFailure>;
    fn lock_contents(
        &mut self,
        program_folder: &Path,
        config_dir: &Path,
        service_sid: &str,
    ) -> Result<(), RightsFailure>;
    fn folder_names_again(&mut self, folder: &Path) -> Result<(), String>;
    fn start(&mut self) -> Result<(), String>;
    fn wait_running(&mut self, within: Duration, log: &Path) -> Result<(), String>;
    fn wait_stays_running(&mut self, within: Duration, log: &Path) -> Result<(), String>;
    fn remove_service(&mut self) -> Result<(), String>;
}

/// Installs the service for the program that runs this.
pub(super) fn install(dir: Option<PathBuf>) -> Result<String, String> {
    let program = program_path()?;
    let program_folder = program
        .parent()
        .ok_or_else(|| format!("The program {} is not in a folder.", program.display()))?
        .to_path_buf();
    let windows_dir = windows_dir()?;
    let config_dir = make_absolute(&folder::of(dir, &program))?;
    let user_sid = rights::current_user_sid().map_err(|error| error.to_string())?;
    let mut system = System::new(program.clone(), windows_dir);
    install_steps(&mut system, &program, &program_folder, &config_dir, &user_sid)?;
    Ok("The LLM Mesh server service is installed and running.".to_owned())
}

/// Runs the steps of an install in order, and takes the service away again if one fails.
fn install_steps(
    steps: &mut dyn Steps,
    program: &Path,
    program_folder: &Path,
    config_dir: &Path,
    user_sid: &str,
) -> Result<(), String> {
    steps.elevated()?;
    match steps.presence()? {
        Presence::Absent => {}
        Presence::Present => return Err("The service is already installed.".to_owned()),
        Presence::Removing => {
            return Err(
                "Windows has not finished removing the service. Try again in a moment.".to_owned(),
            );
        }
    }
    steps.folder_names(program_folder)?;
    steps.server_running(config_dir)?;
    steps.settings_ready(config_dir)?;
    steps.no_links(program_folder)?;
    steps.no_links(config_dir)?;
    let mut may_exist = false;
    let mut rights_changed = false;
    let spec = ServiceSpec {
        program: program.to_path_buf(),
        args: service_args(user_sid, config_dir),
    };
    let result = (|| -> Result<(), String> {
        steps.create(&spec)?;
        may_exist = true;
        let service_sid = steps.account_sid()?;
        match steps.lock_folder(program_folder, &service_sid, user_sid) {
            Ok(()) => rights_changed = true,
            Err(failure) => {
                rights_changed |= failure.changed;
                return Err(failure.message);
            }
        }
        steps.no_links(program_folder)?;
        steps.no_links(config_dir)?;
        steps.folder_names_again(program_folder)?;
        match steps.lock_contents(program_folder, config_dir, &service_sid) {
            Ok(()) => rights_changed = true,
            Err(failure) => {
                rights_changed |= failure.changed;
                return Err(failure.message);
            }
        }
        steps.folder_names_again(program_folder)?;
        steps.start()?;
        let log = config_dir.join(super::log::LOG_FILE);
        steps.wait_running(START_WAIT, &log)?;
        steps.wait_stays_running(START_STEADY, &log)?;
        Ok(())
    })();
    if let Err(mut message) = result {
        if may_exist {
            if let Err(remove_error) = steps.remove_service() {
                message.push_str(&format!(" The service could not be removed: {remove_error}"));
            }
        }
        if rights_changed {
            message.push_str(" The folder's rights stay changed.");
        }
        return Err(message);
    }
    Ok(())
}

/// Removes the service and its account's rights from the two folders.
pub(super) fn remove(dir: Option<PathBuf>) -> Result<String, String> {
    if !is_elevated().map_err(|error| format!("Cannot check whether this console is elevated: {error}"))? {
        return Err(ADMIN_SENTENCE.to_owned());
    }
    let windows_dir = windows_dir()?;
    let manager = ServiceManager::local_computer(None::<&OsStr>, ServiceManagerAccess::CONNECT)
        .map_err(|error| format!("Cannot open the service manager: {}", service_error(&error)))?;
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::QUERY_CONFIG
        | ServiceAccess::STOP
        | ServiceAccess::DELETE;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => service,
        Err(ServiceError::Winapi(error)) => {
            return Err(match error.raw_os_error() {
                Some(code) if code == ERROR_SERVICE_DOES_NOT_EXIST as i32 => {
                    "The service is not installed.".to_owned()
                }
                Some(code) if code == ERROR_SERVICE_MARKED_FOR_DELETE as i32 => {
                    "Windows has not finished removing the service. Try again in a moment.".to_owned()
                }
                _ => format!("Cannot open the service: {error}"),
            });
        }
        Err(error) => {
            return Err(format!("Cannot open the service: {}", service_error(&error)));
        }
    };
    let config = service
        .query_config()
        .map_err(|error| {
            format!("Cannot read the service's command line: {}", service_error(&error))
        })?;
    let line = config.executable_path.as_os_str();
    let program = program_from_command_line(line)
        .ok_or_else(|| "Cannot read the program's path from the service's command line.".to_owned())?;
    let program_folder = program
        .parent()
        .ok_or_else(|| format!("The program {} is not in a folder.", program.display()))?
        .to_path_buf();
    let config_dir = match dir {
        Some(dir) => make_absolute(&dir)?,
        None => match config_dir_from_command_line(line) {
            Some(path) => make_absolute(&path)?,
            None => make_absolute(&folder::of(None, &program))?,
        },
    };
    let service_sid = rights::account_sid(ACCOUNT_NAME)
        .map_err(|error| format!("Cannot read the service's account: {error}"))?;
    delete_service_handle(&service)?;
    drop(service);
    drop(manager);
    wait_removed(REMOVED_WAIT);
    let (folders, skipped) = rights_folders_for_remove(&program_folder, &config_dir, &windows_dir);
    let icacls = icacls_exe(&windows_dir);
    let mut runner = CommandRunner;
    let mut message = "The LLM Mesh server service is removed.".to_owned();
    for note in skipped {
        message.push(' ');
        message.push_str(&note);
    }
    remove_rights(&icacls, &mut runner, &folders, &service_sid)
        .map_err(|error| format!("{message} Its remaining rights could not be taken back: {error}"))?;
    Ok(message)
}

/// The program's real path, without the `\\?\` prefix.
fn program_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| format!("Cannot find this program: {error}"))?;
    let real = fs::canonicalize(&exe).map_err(|error| format!("Cannot find this program: {error}"))?;
    Ok(folder::without_verbatim(real))
}

/// `%SystemRoot%`, or Windows' own answer.
fn windows_dir() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("SystemRoot").filter(|root| !root.is_empty()) {
        return Ok(PathBuf::from(root));
    }
    let mut buffer = vec![0u16; 261];
    // SAFETY: the buffer is writable and its length in wide characters is given.
    let length = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize >= buffer.len() {
        return Err("Cannot find the Windows folder.".to_owned());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length as usize])))
}

/// The full path of `icacls`, as the task requires.
fn icacls_exe(windows_dir: &Path) -> PathBuf {
    windows_dir.join("System32").join("icacls.exe")
}

/// Makes a path absolute, without resolving links, and without a `\\?\` prefix.
fn make_absolute(path: &Path) -> Result<PathBuf, String> {
    let absolute = std::path::absolute(path)
        .map_err(|error| format!("Cannot make {} absolute: {error}", path.display()))?;
    Ok(folder::without_verbatim(absolute))
}

/// The command line of the service: the program, then `service-run` with who installed it and
/// the settings folder.
fn service_args(user_sid: &str, config_dir: &Path) -> Vec<OsString> {
    vec![
        OsString::from("service-run"),
        OsString::from("--user"),
        OsString::from(user_sid),
        OsString::from("--config-dir"),
        config_dir.as_os_str().to_owned(),
    ]
}

/// Quotes one argument as `CommandLineToArgvW` reads it back.
fn quote_argument(part: &[u16], out: &mut Vec<u16>) {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let needs_quotes = part.is_empty()
        || part
            .iter()
            .any(|&unit| matches!(unit, 0x20 | 0x09 | 0x0a | 0x0b | 0x0d | QUOTE));
    if !needs_quotes {
        out.extend_from_slice(part);
        return;
    }
    out.push(QUOTE);
    let mut backslashes = 0usize;
    for &unit in part {
        if unit == BACKSLASH {
            backslashes += 1;
            continue;
        }
        if unit == QUOTE {
            out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2 + 1));
            out.push(QUOTE);
        } else {
            out.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            out.push(unit);
        }
        backslashes = 0;
    }
    out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2));
    out.push(QUOTE);
}

/// Quotes the program's path as `CommandLineToArgvW` reads its first argument: quotes and
/// backslashes are literal there, and only blanks need the outer quotes.
fn quote_program(part: &[u16], out: &mut Vec<u16>) {
    let needs_quotes = part.is_empty()
        || part
            .iter()
            .any(|&unit| matches!(unit, 0x20 | 0x09 | 0x0a | 0x0b | 0x0d));
    if !needs_quotes {
        out.extend_from_slice(part);
        return;
    }
    out.push(b'"' as u16);
    out.extend_from_slice(part);
    out.push(b'"' as u16);
}

/// The command line for `program` and `args`, escaped so that `CommandLineToArgvW` gives them
/// back unchanged. Windows paths cannot hold a quote, which the first argument cannot escape.
fn command_line(program: &Path, args: &[OsString]) -> OsString {
    let mut out = Vec::new();
    let program: Vec<u16> = program.as_os_str().encode_wide().collect();
    quote_program(&program, &mut out);
    for arg in args {
        out.push(b' ' as u16);
        let arg: Vec<u16> = arg.encode_wide().collect();
        quote_argument(&arg, &mut out);
    }
    OsString::from_wide(&out)
}

/// The arguments of `CommandLineToArgvW`, as `std::ffi::OsString`s.
fn split_command_line(line: &OsStr) -> Vec<OsString> {
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    let wide: Vec<u16> = line.encode_wide().chain(std::iter::once(0)).collect();
    let mut count = 0i32;
    // SAFETY: `wide` is NUL-terminated; the returned array is freed below.
    let argv = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut count) };
    if argv.is_null() || count <= 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count as usize);
    // SAFETY: `argv` has `count` entries, each a NUL-terminated string.
    unsafe {
        for index in 0..count as usize {
            let item = *argv.add(index);
            let mut length = 0usize;
            while *item.add(length) != 0 {
                length += 1;
            }
            out.push(OsString::from_wide(std::slice::from_raw_parts(item, length)));
        }
        LocalFree(argv as HLOCAL);
    }
    out
}

/// The program's path in the service's command line, if there is one.
fn program_from_command_line(line: &OsStr) -> Option<PathBuf> {
    split_command_line(line).into_iter().next().map(PathBuf::from)
}

/// The `--config-dir` in the service's command line, if there is one.
fn config_dir_from_command_line(line: &OsStr) -> Option<PathBuf> {
    let mut args = split_command_line(line).into_iter();
    args.next()?;
    while let Some(arg) = args.next() {
        if arg == OsStr::new("--config-dir") {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

/// Whether an entry in the program's folder may be there.
pub(crate) fn is_allowed_name(program_name: &OsStr, name: &OsStr) -> bool {
    let Some(name) = name.to_str() else { return false };
    let lower = name.to_ascii_lowercase();
    if lower == "licenses.txt" || lower == "config" || lower.starts_with("readme") {
        return true;
    }
    if lower.starts_with("llm-mesh-server-v") {
        return true;
    }
    let Some(program) = program_name.to_str() else { return false };
    let program = program.to_ascii_lowercase();
    if lower == program {
        return true;
    }
    let program = Path::new(program_name);
    let stem = program.file_stem().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    let extension = program.extension().and_then(OsStr::to_str).map(str::to_ascii_lowercase);
    if let Some(stem) = stem {
        for suffix in [".new", ".old", ".failed"] {
            let mut ours = format!("{stem}{suffix}");
            if let Some(extension) = &extension {
                ours.push('.');
                ours.push_str(extension);
            }
            if lower == ours {
                return true;
            }
        }
    }
    false
}

/// Refuses a program's folder that holds anything that is not the server's.
fn check_folder_names(program: &Path) -> Result<(), String> {
    let folder = program
        .parent()
        .ok_or_else(|| format!("The program {} is not in a folder.", program.display()))?;
    let program_name = program
        .file_name()
        .ok_or_else(|| format!("The program {} has no name.", program.display()))?;
    let entries = fs::read_dir(folder)
        .map_err(|error| format!("Cannot read the program's folder {}: {error}", folder.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("Cannot read the program's folder {}: {error}", folder.display()))?;
        let name = entry.file_name();
        if !is_allowed_name(program_name, &name) {
            return Err(format!(
                "The program's folder {} holds something that is not the server's: {}. Move the server to a folder of its own.",
                folder.display(),
                name.to_string_lossy()
            ));
        }
    }
    Ok(())
}

/// Why a folder may not have its rights changed.
fn path_problem(folder: &Path, windows_root: &Path) -> Option<String> {
    if !folder.is_absolute() {
        return Some(format!("The folder {} is not an absolute path.", folder.display()));
    }
    if folder.parent().is_none() {
        return Some(format!(
            "The folder {} is a drive's root. Use a folder of its own.",
            folder.display()
        ));
    }
    if is_network_path(folder) || is_remote_drive(folder) {
        return Some(format!("The folder {} is on a network.", folder.display()));
    }
    if is_inside(folder, windows_root) {
        return Some(format!(
            "The folder {} is in the Windows folder. Use a folder of its own.",
            folder.display()
        ));
    }
    None
}

fn is_network_path(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if !matches!(prefix.kind(), Prefix::Disk(_))
    )
}

/// A mapped network drive has a letter; its root says that it is on a network.
fn is_remote_drive(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: `root` is a NUL-terminated wide string of a drive's root.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

fn is_inside(path: &Path, base: &Path) -> bool {
    let mut base_components = base.components();
    for component in path.components() {
        match base_components.next() {
            Some(base_component) => {
                if !component_eq(component, base_component) {
                    return false;
                }
            }
            None => return true,
        }
    }
    base_components.next().is_none()
}

fn component_eq(a: Component<'_>, b: Component<'_>) -> bool {
    match (a, b) {
        (Component::Prefix(a), Component::Prefix(b)) => {
            os_eq_ignore_ascii_case(a.as_os_str(), b.as_os_str())
        }
        (Component::RootDir, Component::RootDir) => true,
        (Component::CurDir, Component::CurDir) => true,
        (Component::ParentDir, Component::ParentDir) => true,
        (Component::Normal(a), Component::Normal(b)) => os_eq_ignore_ascii_case(a, b),
        _ => false,
    }
}

fn os_eq_ignore_ascii_case(a: &OsStr, b: &OsStr) -> bool {
    let mut a = a.encode_wide();
    let mut b = b.encode_wide();
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) => {
                let lower = |unit: u16| {
                    if (b'A' as u16..=b'Z' as u16).contains(&unit) {
                        unit + (b'a' - b'A') as u16
                    } else {
                        unit
                    }
                };
                if lower(x) != lower(y) {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || metadata.file_type().is_symlink()
}

/// Before rights are changed: the folder is none of a root, the Windows folder or a network, and
/// neither it nor anything in it is a link or a junction.
fn check_no_links(folder: &Path, windows_root: &Path) -> Result<(), String> {
    if let Some(problem) = path_problem(folder, windows_root) {
        return Err(problem);
    }
    let metadata = fs::symlink_metadata(folder)
        .map_err(|error| format!("Cannot read the folder {}: {error}", folder.display()))?;
    if is_reparse_point(&metadata) {
        return Err(format!(
            "The folder {} is a link or junction. Use a folder of its own.",
            folder.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!("The folder {} is not a folder.", folder.display()));
    }
    check_no_links_in(folder)
}

/// The immediate entries of a folder, sorted, with an error for one that cannot be read.
fn read_dir_sorted(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let entries =
        fs::read_dir(folder).map_err(|error| format!("Cannot read the folder {}: {error}", folder.display()))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Cannot read the folder {}: {error}", folder.display()))?;
        paths.push(entry.path());
    }
    paths.sort();
    Ok(paths)
}

fn check_no_links_in(folder: &Path) -> Result<(), String> {
    let entries = fs::read_dir(folder)
        .map_err(|error| format!("Cannot read the folder {}: {error}", folder.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Cannot read the folder {}: {error}", folder.display()))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        if is_reparse_point(&metadata) {
            return Err(format!(
                "The folder {} holds a link or junction: {}",
                folder.display(),
                path.display()
            ));
        }
        if metadata.is_dir() {
            check_no_links_in(&path)?;
        }
    }
    Ok(())
}

/// Runs `icacls` or stands in for it in tests.
trait Runner {
    fn run(&mut self, exe: &Path, args: &[OsString]) -> Result<(), String>;
}

struct CommandRunner;

impl Runner for CommandRunner {
    fn run(&mut self, exe: &Path, args: &[OsString]) -> Result<(), String> {
        let output = Command::new(exe)
            .args(args)
            .output()
            .map_err(|error| format!("cannot run {}: {error}", exe.display()))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
        Err(format!("{} failed: {detail}", exe.display()))
    }
}

fn os_vec(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn owner_args(folder: &Path) -> Vec<OsString> {
    let mut args = vec![folder.as_os_str().to_owned()];
    args.extend(os_vec(&["/setowner", &format!("*{ADMINISTRATORS_SID}"), "/T", "/Q"]));
    args
}

fn reset_folder_args(folder: &Path) -> Vec<OsString> {
    let mut args = vec![folder.as_os_str().to_owned()];
    args.extend(os_vec(&["/reset", "/Q"]));
    args
}

fn lock_folder_args(folder: &Path, service_sid: &str, user_sid: &str) -> Vec<OsString> {
    let mut args = vec![folder.as_os_str().to_owned()];
    args.push(OsString::from("/inheritance:r"));
    args.push(OsString::from("/grant:r"));
    args.push(OsString::from(format!("*{SYSTEM_SID}:(OI)(CI)F")));
    args.push(OsString::from(format!("*{ADMINISTRATORS_SID}:(OI)(CI)F")));
    args.push(OsString::from(format!("*{service_sid}:(OI)(CI)M")));
    args.push(OsString::from(format!("*{user_sid}:(OI)(CI)M")));
    args.push(OsString::from("/Q"));
    args
}

fn reset_args(child: &Path) -> Vec<OsString> {
    let mut args = vec![child.as_os_str().to_owned()];
    args.extend(os_vec(&["/reset", "/T", "/Q"]));
    args
}

fn grant_config_args(config_dir: &Path, service_sid: &str) -> Vec<OsString> {
    let mut args = vec![config_dir.as_os_str().to_owned(), OsString::from("/grant:r")];
    args.push(OsString::from(format!("*{service_sid}:(OI)(CI)M")));
    args.push(OsString::from("/Q"));
    args
}

fn grant_config_file_args(file: &Path, service_sid: &str) -> Vec<OsString> {
    let mut args = vec![file.as_os_str().to_owned(), OsString::from("/grant:r")];
    args.push(OsString::from(format!("*{service_sid}:M")));
    args.push(OsString::from("/Q"));
    args
}

fn remove_folder_args(folder: &Path, service_sid: &str) -> Vec<OsString> {
    let mut args = vec![folder.as_os_str().to_owned(), OsString::from("/remove")];
    args.push(OsString::from(format!("*{service_sid}")));
    args.extend(os_vec(&["/T", "/C", "/Q"]));
    args
}

fn run_rights_step(
    icacls: &Path,
    runner: &mut dyn Runner,
    args: Vec<OsString>,
    changed: &mut bool,
) -> Result<(), RightsFailure> {
    match runner.run(icacls, &args) {
        Ok(()) => {
            *changed = true;
            Ok(())
        }
        Err(message) => Err(RightsFailure { message, changed: *changed }),
    }
}

/// Locks the program's folder itself to our four accounts before anything with `/T` runs.
fn lock_folder_with(
    icacls: &Path,
    runner: &mut dyn Runner,
    folder: &Path,
    service_sid: &str,
    user_sid: &str,
) -> Result<(), RightsFailure> {
    let mut changed = false;
    run_rights_step(icacls, runner, reset_folder_args(folder), &mut changed)?;
    run_rights_step(
        icacls,
        runner,
        lock_folder_args(folder, service_sid, user_sid),
        &mut changed,
    )
}

/// The commands that reset everything in the program's folder to inherit from it.
fn reset_content_args(program_folder: &Path) -> Result<Vec<Vec<OsString>>, String> {
    let children = read_dir_sorted(program_folder)?;
    Ok(children.into_iter().map(|child| reset_args(&child)).collect())
}

/// Gives the program's folder and its contents their rights, then the service's account modify
/// on another settings folder.
fn lock_contents_with(
    icacls: &Path,
    runner: &mut dyn Runner,
    program_folder: &Path,
    config_dir: &Path,
    service_sid: &str,
) -> Result<(), RightsFailure> {
    let mut changed = false;
    run_rights_step(icacls, runner, owner_args(program_folder), &mut changed)?;
    let content = reset_content_args(program_folder)
        .map_err(|message| RightsFailure { message, changed })?;
    for args in content {
        run_rights_step(icacls, runner, args, &mut changed)?;
    }
    let default_config = program_folder.join("config");
    if !same_path(config_dir, &default_config) {
        let mut grants = Vec::new();
        collect_config_grants(config_dir, service_sid, &mut grants)
            .map_err(|message| RightsFailure { message, changed })?;
        for args in grants {
            run_rights_step(icacls, runner, args, &mut changed)?;
        }
    }
    Ok(())
}

/// Gives the service account modify on a settings folder and on every file that is there
/// already: a file with its own rights does not inherit them from the folder.
fn collect_config_grants(
    path: &Path,
    service_sid: &str,
    out: &mut Vec<Vec<OsString>>,
) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
    if metadata.is_dir() {
        out.push(grant_config_args(path, service_sid));
        for child in read_dir_sorted(path)? {
            collect_config_grants(&child, service_sid, out)?;
        }
    } else {
        out.push(grant_config_file_args(path, service_sid));
    }
    Ok(())
}

/// The folders whose rights `remove` may take back, and the sentence for each it must skip.
fn rights_folders_for_remove(
    program_folder: &Path,
    config_dir: &Path,
    windows_root: &Path,
) -> (Vec<PathBuf>, Vec<String>) {
    let mut folders = Vec::new();
    let mut skipped = Vec::new();
    let mut candidates = vec![program_folder.to_path_buf()];
    if !same_path(program_folder, config_dir) {
        candidates.push(config_dir.to_path_buf());
    }
    for folder in candidates {
        if let Err(error) = fs::symlink_metadata(&folder)
            && error.kind() == io::ErrorKind::NotFound
        {
            continue;
        }
        match check_no_links(&folder, windows_root) {
            Ok(()) => folders.push(folder),
            Err(reason) => skipped.push(format!(
                "The rights of {} were not taken back: {reason}",
                folder.display()
            )),
        }
    }
    (folders, skipped)
}

/// Takes the service account's rights back from the folders that are safe to touch.
fn remove_rights(
    icacls: &Path,
    runner: &mut dyn Runner,
    folders: &[PathBuf],
    service_sid: &str,
) -> Result<(), String> {
    for folder in folders {
        runner.run(icacls, &remove_folder_args(folder, service_sid))?;
    }
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    let mut a = a.components();
    let mut b = b.components();
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) => {
                if !component_eq(x, y) {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Said when the service stopped right after it had said that it was running.
fn stopped_startup_message(log: &Path) -> String {
    format!("The service stopped again at once. See {}.", log.display())
}

/// Said when a hand-over did not bring the service back within `HAND_OVER_WAIT`.
fn hand_over_failed(log: &Path) -> String {
    format!(
        "The service stopped for an update and was not running after {} seconds. See {}.",
        HAND_OVER_WAIT.as_secs(),
        log.display()
    )
}

/// Waits for the service to say that it runs. While `update.json` is in the settings folder, a
/// stop is a hand-over: wait up to `HAND_OVER_WAIT` for it to run again.
fn wait_for_running<L, N, S>(
    within: Duration,
    note: &Path,
    log: &Path,
    mut look: L,
    mut now: N,
    mut sleep: S,
) -> Result<(), String>
where
    L: FnMut() -> Result<ServiceState, String>,
    N: FnMut() -> Instant,
    S: FnMut(Duration),
{
    let start_until = now() + within;
    let mut hand_over_until: Option<Instant> = None;
    loop {
        let state = look()?;
        if state == ServiceState::Running {
            return Ok(());
        }
        if note.exists() {
            let deadline = *hand_over_until.get_or_insert_with(|| now() + HAND_OVER_WAIT);
            if now() >= deadline {
                return Err(hand_over_failed(log));
            }
        } else if state == ServiceState::Stopped {
            return Err("The service stopped while it was starting.".to_owned());
        } else if now() >= start_until {
            return Err(format!(
                "The service was not running after {} seconds.",
                within.as_secs()
            ));
        }
        sleep(POLL);
    }
}

/// Watches the service for `within`. While `update.json` is in the settings folder, a stop is a
/// hand-over: wait up to `HAND_OVER_WAIT` for it to run again, then watch for `within` again.
fn watch_stays_running<L, N, S>(
    within: Duration,
    note: &Path,
    log: &Path,
    mut look: L,
    mut now: N,
    mut sleep: S,
) -> Result<(), String>
where
    L: FnMut() -> Result<ServiceState, String>,
    N: FnMut() -> Instant,
    S: FnMut(Duration),
{
    let mut steady_until = now() + within;
    let mut hand_over_until: Option<Instant> = None;
    loop {
        let state = look()?;
        if state == ServiceState::Running {
            if hand_over_until.take().is_some() {
                steady_until = now() + within;
            }
            if now() >= steady_until {
                return Ok(());
            }
        } else if note.exists() {
            let deadline = *hand_over_until.get_or_insert_with(|| now() + HAND_OVER_WAIT);
            if now() >= deadline {
                return Err(hand_over_failed(log));
            }
        } else if state == ServiceState::Stopped {
            return Err(stopped_startup_message(log));
        } else if now() >= steady_until {
            return Ok(());
        }
        sleep(POLL);
    }
}

/// Whether this console is elevated.
fn is_elevated() -> io::Result<bool> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is writable; the process handle is this process's pseudo handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut needed = 0u32;
        // SAFETY: `elevation` is writable and its size is given.
        let got = unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                &mut elevation as *mut TOKEN_ELEVATION as *mut _,
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut needed,
            )
        };
        if got == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(elevation.TokenIsElevated != 0)
    })();
    // SAFETY: `token` came from `OpenProcessToken`.
    unsafe { CloseHandle(token) };
    result
}

/// The real service manager and the real `icacls`.
struct System {
    program: PathBuf,
    windows_dir: PathBuf,
}

impl System {
    fn new(program: PathBuf, windows_dir: PathBuf) -> Self {
        Self { program, windows_dir }
    }

    fn manager(&self) -> Result<ServiceManager, String> {
        ServiceManager::local_computer(None::<&OsStr>, ServiceManagerAccess::CONNECT).map_err(
            |error| format!("Cannot open the service manager: {}", service_error(&error)),
        )
    }
}

impl Steps for System {
    fn elevated(&mut self) -> Result<(), String> {
        match is_elevated() {
            Ok(true) => Ok(()),
            Ok(false) => Err(ADMIN_SENTENCE.to_owned()),
            Err(error) => Err(format!("Cannot check whether this console is elevated: {error}")),
        }
    }

    fn presence(&mut self) -> Result<Presence, String> {
        let manager = self.manager()?;
        match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
            Ok(_) => Ok(Presence::Present),
            Err(ServiceError::Winapi(error)) => match error.raw_os_error() {
                Some(code) if code == ERROR_SERVICE_DOES_NOT_EXIST as i32 => Ok(Presence::Absent),
                Some(code) if code == ERROR_SERVICE_MARKED_FOR_DELETE as i32 => Ok(Presence::Removing),
                _ => Err(format!("Cannot look for the service: {error}")),
            },
            Err(error) => {
                Err(format!("Cannot look for the service: {}", service_error(&error)))
            }
        }
    }

    fn folder_names(&mut self, folder: &Path) -> Result<(), String> {
        let program = folder.join(
            self.program
                .file_name()
                .ok_or_else(|| format!("The program {} has no name.", self.program.display()))?,
        );
        check_folder_names(&program)
    }

    fn server_running(&mut self, dir: &Path) -> Result<(), String> {
        match instance::holder(dir) {
            Some(holder) => Err(holder.sentence(dir)),
            None => Ok(()),
        }
    }

    fn settings_ready(&mut self, dir: &Path) -> Result<(), String> {
        folder::make_ready(dir)
    }

    fn create(&mut self, spec: &ServiceSpec) -> Result<(), String> {
        create_service_windows(spec)
    }

    fn account_sid(&mut self) -> Result<String, String> {
        rights::account_sid(ACCOUNT_NAME).map_err(|error| error.to_string())
    }

    fn no_links(&mut self, folder: &Path) -> Result<(), String> {
        check_no_links(folder, &self.windows_dir)
    }

    fn lock_folder(
        &mut self,
        folder: &Path,
        service_sid: &str,
        user_sid: &str,
    ) -> Result<(), RightsFailure> {
        let icacls = icacls_exe(&self.windows_dir);
        lock_folder_with(&icacls, &mut CommandRunner, folder, service_sid, user_sid)
    }

    fn lock_contents(
        &mut self,
        program_folder: &Path,
        config_dir: &Path,
        service_sid: &str,
    ) -> Result<(), RightsFailure> {
        let icacls = icacls_exe(&self.windows_dir);
        lock_contents_with(
            &icacls,
            &mut CommandRunner,
            program_folder,
            config_dir,
            service_sid,
        )
    }

    fn folder_names_again(&mut self, folder: &Path) -> Result<(), String> {
        self.folder_names(folder)
    }

    fn start(&mut self) -> Result<(), String> {
        let manager = self.manager()?;
        let service = manager
            .open_service(SERVICE_NAME, ServiceAccess::START)
            .map_err(|error| {
                format!("Cannot open the service to start it: {}", service_error(&error))
            })?;
        match service.start::<&OsStr>(&[]) {
            Ok(()) => Ok(()),
            Err(ServiceError::Winapi(error))
                if error.raw_os_error() == Some(ERROR_SERVICE_ALREADY_RUNNING as i32) =>
            {
                Ok(())
            }
            Err(error) => Err(format!("Cannot start the service: {}", service_error(&error))),
        }
    }

    fn wait_running(&mut self, within: Duration, log: &Path) -> Result<(), String> {
        let manager = self.manager()?;
        let service = manager
            .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS)
            .map_err(|error| {
                format!("Cannot look at the service: {}", service_error(&error))
            })?;
        let note = log.with_file_name(crate::server::update::UPDATE_FILE);
        wait_for_running(
            within,
            &note,
            log,
            || {
                service
                    .query_status()
                    .map(|status| status.current_state)
                    .map_err(|error| {
                        format!("Cannot look at the service: {}", service_error(&error))
                    })
            },
            Instant::now,
            std::thread::sleep,
        )
    }

    fn wait_stays_running(&mut self, within: Duration, log: &Path) -> Result<(), String> {
        let manager = self.manager()?;
        let service = manager
            .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS)
            .map_err(|error| {
                format!("Cannot look at the service: {}", service_error(&error))
            })?;
        let note = log.with_file_name(crate::server::update::UPDATE_FILE);
        watch_stays_running(
            within,
            &note,
            log,
            || {
                service
                    .query_status()
                    .map(|status| status.current_state)
                    .map_err(|error| {
                        format!("Cannot look at the service: {}", service_error(&error))
                    })
            },
            Instant::now,
            std::thread::sleep,
        )
    }

    fn remove_service(&mut self) -> Result<(), String> {
        delete_service()
    }
}

/// Makes the service with its account and recovery, then its SIDs and time-outs.
fn create_service_windows(spec: &ServiceSpec) -> Result<(), String> {
    let command = spec.command_line();
    let name = wide(OsStr::new(SERVICE_NAME));
    let display = wide(OsStr::new(DISPLAY_NAME));
    let path = wide(&command);
    let account = wide(OsStr::new(ACCOUNT_NAME));
    // SAFETY: all pointers are to live, NUL-terminated wide strings.
    let manager = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CREATE_SERVICE) };
    if manager.is_null() {
        return Err(format!(
            "Cannot open the service manager: {}",
            io::Error::last_os_error()
        ));
    }
    // SAFETY: the handles and pointers are valid; the handle is closed below.
    let service = unsafe {
        CreateServiceW(
            manager,
            name.as_ptr(),
            display.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            account.as_ptr(),
            std::ptr::null(),
        )
    };
    let error = if service.is_null() {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    if !service.is_null() {
        // SAFETY: the handle came from `CreateServiceW`.
        unsafe { CloseServiceHandle(service) };
    }
    // SAFETY: the handle came from `OpenSCManagerW`.
    unsafe { CloseServiceHandle(manager) };
    if let Some(error) = error {
        return Err(match error.raw_os_error() {
            Some(code) if code == windows_sys::Win32::Foundation::ERROR_SERVICE_EXISTS as i32 => {
                "The service is already installed.".to_owned()
            }
            _ => format!("Cannot make the service: {error}"),
        });
    }
    let configured = (|| -> Result<(), String> {
        let manager = ServiceManager::local_computer(None::<&OsStr>, ServiceManagerAccess::CONNECT)
            .map_err(|error| {
                format!("Cannot open the service manager: {}", service_error(&error))
            })?;
        // ChangeServiceConfig2W wants SERVICE_START on the handle when a failure action asks
        // Windows to restart the service, as the actions below do.
        let service = manager
            .open_service(
                SERVICE_NAME,
                ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
            )
            .map_err(|error| {
                format!("Cannot open the new service: {}", service_error(&error))
            })?;
        let actions = (0..RESTART_ACTIONS)
            .map(|_| ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: RESTART_DELAY,
            })
            .collect();
        service
            .update_failure_actions(ServiceFailureActions {
                reset_period: ServiceFailureResetPeriod::Never,
                reboot_msg: None,
                command: None,
                actions: Some(actions),
            })
            .map_err(|error| {
                format!("Cannot set how the service starts again: {}", service_error(&error))
            })?;
        service
            .set_failure_actions_on_non_crash_failures(true)
            .map_err(|error| {
                format!(
                    "Cannot set how the service starts again after an error: {}",
                    service_error(&error)
                )
            })?;
        service
            .set_preshutdown_timeout(SHUTDOWN_WAIT)
            .map_err(|error| {
                format!(
                    "Cannot set how long Windows waits for the service at shutdown: {}",
                    service_error(&error)
                )
            })?;
        Ok(())
    })();
    if let Err(message) = configured {
        return match delete_service() {
            Ok(()) => Err(message),
            Err(error) => Err(format!("{message} The service could not be removed: {error}")),
        };
    }
    Ok(())
}

/// Stops and deletes an opened service, and waits a little for Windows to finish.
fn delete_service_handle(service: &windows_service::service::Service) -> Result<(), String> {
    stop_service(service)?;
    match service.delete() {
        Ok(()) => {}
        Err(ServiceError::Winapi(error))
            if error.raw_os_error() == Some(ERROR_SERVICE_MARKED_FOR_DELETE as i32) => {}
        Err(error) => return Err(format!("Cannot delete the service: {}", service_error(&error))),
    }
    Ok(())
}

/// Deletes the service if it is there, after stopping it.
fn delete_service() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&OsStr>, ServiceManagerAccess::CONNECT)
        .map_err(|error| format!("Cannot open the service manager: {}", service_error(&error)))?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => service,
        Err(ServiceError::Winapi(error))
            if matches!(
                error.raw_os_error(),
                Some(code)
                    if code == ERROR_SERVICE_DOES_NOT_EXIST as i32
                        || code == ERROR_SERVICE_MARKED_FOR_DELETE as i32
            ) =>
        {
            return Ok(());
        }
        Err(error) => {
            return Err(format!("Cannot open the service: {}", service_error(&error)));
        }
    };
    delete_service_handle(&service)?;
    drop(service);
    drop(manager);
    wait_removed(REMOVED_WAIT);
    Ok(())
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Stops the service and waits up to 150 seconds for it to have stopped.
fn stop_service(service: &windows_service::service::Service) -> Result<(), String> {
    let status = service
        .query_status()
        .map_err(|error| {
            format!("Cannot look at the service: {}", service_error(&error))
        })?;
    match status.current_state {
        ServiceState::Stopped => return Ok(()),
        ServiceState::StopPending => {
            wait_stopped(service, SHUTDOWN_WAIT)?;
            return Ok(());
        }
        _ => {}
    }
    match service.stop() {
        Ok(_) => {}
        Err(ServiceError::Winapi(error))
            if error.raw_os_error() == Some(ERROR_SERVICE_NOT_ACTIVE as i32) => {}
        Err(error) => return Err(format!("Cannot stop the service: {}", service_error(&error))),
    }
    wait_stopped(service, SHUTDOWN_WAIT)
}

fn wait_stopped(
    service: &windows_service::service::Service,
    within: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + within;
    loop {
        let status = service
            .query_status()
            .map_err(|error| {
                format!("Cannot look at the service: {}", service_error(&error))
            })?;
        if status.current_state == ServiceState::Stopped {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "The service did not stop within {} seconds.",
                within.as_secs()
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// Waits a little for Windows to finish removing a deleted service.
fn wait_removed(within: Duration) {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        let Ok(manager) =
            ServiceManager::local_computer(None::<&OsStr>, ServiceManagerAccess::CONNECT)
        else {
            return;
        };
        match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
            Err(ServiceError::Winapi(error))
                if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) =>
            {
                return;
            }
            _ => std::thread::sleep(POLL),
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    fn shown(args: &[OsString]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn service_command_line_round_trips_blanks_quotes_and_a_trailing_backslash() {
        for program in [
            PathBuf::from(r"C:\Program Files\LLM Mesh with space\llm-mesh-server.exe"),
            PathBuf::from(r"C:\Program Files\LLM Mesh with space\a folder with space\"),
            PathBuf::from(r#"C:\LLM"Mesh\llm-mesh-server.exe"#),
        ] {
            let args = vec![
                OsString::from("service-run"),
                OsString::from("--user"),
                OsString::from("S-1-5-21-1-2-3-1001"),
                OsString::from("--config-dir"),
                OsString::from(r#"C:\Users\Some One\My "quoted" settings\"#),
            ];
            let line = command_line(&program, &args);
            let parsed = split_command_line(&line);
            assert_eq!(parsed.len(), args.len() + 1, "{}", line.to_string_lossy());
            assert_eq!(PathBuf::from(&parsed[0]), program);
            assert_eq!(&parsed[1..], &args[..]);
            assert_eq!(program_from_command_line(&line), Some(program.clone()));
            assert_eq!(
                config_dir_from_command_line(&line),
                Some(PathBuf::from(r#"C:\Users\Some One\My "quoted" settings\"#))
            );
        }
    }

    #[test]
    fn the_service_command_line_carries_the_absolute_settings_folder() {
        let config_dir = Path::new(r"C:\Program Files\LLM Mesh\config");
        let args = service_args("S-1-5-21-1", config_dir);
        assert_eq!(
            shown(&args),
            strings(&[
                "service-run",
                "--user",
                "S-1-5-21-1",
                "--config-dir",
                r"C:\Program Files\LLM Mesh\config",
            ])
        );
    }

    #[test]
    fn only_the_names_of_the_server_may_be_in_its_folder() {
        let temp = tempdir().unwrap();
        let program = temp.path().join("llm-mesh-server.exe");
        fs::write(&program, b"program").unwrap();
        for name in [
            "llm-mesh-server.new.exe",
            "llm-mesh-server.old.exe",
            "llm-mesh-server.failed.exe",
            "licenses.txt",
            "README.md",
            "llm-mesh-server-v0.4.0-windows-x64.zip",
        ] {
            fs::write(temp.path().join(name), b"").unwrap();
        }
        fs::create_dir(temp.path().join("config")).unwrap();
        check_folder_names(&program).unwrap();

        let other = temp.path().join("notes.txt");
        fs::write(&other, b"not ours").unwrap();
        let error = check_folder_names(&program).expect_err("a foreign file was accepted");
        assert!(error.contains("notes.txt"), "{error}");
    }

    #[test]
    fn roots_the_windows_folder_and_network_paths_are_refused() {
        let windows = Path::new(r"C:\Windows");
        for bad in [
            Path::new(r"C:\"),
            Path::new(r"\\server\share\folder"),
            Path::new(r"c:\windows"),
            Path::new(r"C:\Windows\System32\server"),
        ] {
            assert!(path_problem(bad, windows).is_some(), "{}", bad.display());
        }
        let temp = tempdir().unwrap();
        assert!(path_problem(temp.path(), windows).is_none());
        let sibling = Path::new(r"C:\WindowsApps\server");
        assert!(path_problem(sibling, windows).is_none());
    }

    #[test]
    fn a_link_in_the_folder_is_refused() {
        let temp = tempdir().unwrap();
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let link = folder.join("link");
        if std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            eprintln!("not checked: this user cannot make a link");
            return;
        }
        let windows = Path::new(r"C:\Windows");
        assert!(check_no_links(&folder, windows).is_err());
    }

    #[test]
    fn the_icacls_arguments_name_sids_and_are_in_order() {
        let windows = Path::new(r"C:\Windows");
        let icacls = icacls_exe(windows);
        assert_eq!(icacls, PathBuf::from(r"C:\Windows\System32\icacls.exe"));
        let folder = Path::new(r"C:\Program Files\LLM Mesh");
        assert_eq!(
            shown(&owner_args(folder)),
            strings(&[
                r"C:\Program Files\LLM Mesh",
                "/setowner",
                "*S-1-5-32-544",
                "/T",
                "/Q",
            ])
        );
        assert_eq!(
            shown(&reset_folder_args(folder)),
            strings(&[r"C:\Program Files\LLM Mesh", "/reset", "/Q"])
        );
        assert_eq!(
            shown(&lock_folder_args(folder, "S-1-5-80-1", "S-1-5-21-1")),
            strings(&[
                r"C:\Program Files\LLM Mesh",
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:(OI)(CI)F",
                "*S-1-5-32-544:(OI)(CI)F",
                "*S-1-5-80-1:(OI)(CI)M",
                "*S-1-5-21-1:(OI)(CI)M",
                "/Q",
            ])
        );
        let child = Path::new(r"C:\Program Files\LLM Mesh\config");
        assert_eq!(
            shown(&reset_args(child)),
            strings(&[r"C:\Program Files\LLM Mesh\config", "/reset", "/T", "/Q"])
        );
        let config = Path::new(r"D:\Mesh Settings");
        assert_eq!(
            shown(&grant_config_args(config, "S-1-5-80-1")),
            strings(&[r"D:\Mesh Settings", "/grant:r", "*S-1-5-80-1:(OI)(CI)M", "/Q"])
        );
        let config_file = Path::new(r"D:\Mesh Settings\config.json");
        assert_eq!(
            shown(&grant_config_file_args(config_file, "S-1-5-80-1")),
            strings(&[r"D:\Mesh Settings\config.json", "/grant:r", "*S-1-5-80-1:M", "/Q"])
        );
        assert_eq!(
            shown(&remove_folder_args(folder, "S-1-5-80-1")),
            strings(&[
                r"C:\Program Files\LLM Mesh",
                "/remove",
                "*S-1-5-80-1",
                "/T",
                "/C",
                "/Q",
            ])
        );
    }

    struct FakeRunner {
        seen: Vec<(PathBuf, Vec<OsString>)>,
        fail_after: Option<usize>,
    }

    impl Runner for FakeRunner {
        fn run(&mut self, exe: &Path, args: &[OsString]) -> Result<(), String> {
            if self.fail_after == Some(self.seen.len()) {
                return Err("icacls failed".to_owned());
            }
            self.seen.push((exe.to_path_buf(), args.to_vec()));
            Ok(())
        }
    }

    fn file_sddl(path: &Path) -> String {
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the path is NUL-terminated and the descriptor is freed below.
        let error = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(error, 0);
        let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: the descriptor came from GetNamedSecurityInfoW and the text is freed below.
        let made = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(made, 0);
        // SAFETY: the system returned NUL-terminated text.
        let sddl = unsafe {
            let mut length = 0usize;
            while *text.add(length) != 0 {
                length += 1;
            }
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text as HLOCAL);
            LocalFree(descriptor as HLOCAL);
            sddl
        };
        sddl
    }

    fn ace_sids(sddl: &str) -> Vec<String> {
        let body = sddl.strip_prefix("D:").unwrap_or(sddl);
        let mut sids = Vec::new();
        for ace in body.split('(').skip(1) {
            let ace = ace.trim_end_matches(')');
            let parts: Vec<&str> = ace.split(';').collect();
            assert!(parts.len() >= 6, "{sddl}");
            let sid = match parts[5] {
                "SY" => "S-1-5-18",
                "BA" => "S-1-5-32-544",
                "BU" => "S-1-5-32-545",
                other => other,
            };
            sids.push(sid.to_owned());
        }
        sids
    }

    #[test]
    fn the_real_icacls_leaves_exactly_the_four_accounts_on_the_folder_and_a_file() {
        use std::collections::HashSet;

        let temp = tempdir().unwrap();
        let folder = temp.path().join("program");
        fs::create_dir(&folder).unwrap();
        let file = folder.join("llm-mesh-server.exe");
        fs::write(&file, b"program").unwrap();
        let icacls = icacls_exe(&windows_dir().unwrap());
        let mut runner = CommandRunner;
        for path in [&folder, &file] {
            let args = vec![
                path.as_os_str().to_owned(),
                OsString::from("/grant"),
                OsString::from("*S-1-1-0:(F)"),
                OsString::from("/Q"),
            ];
            runner.run(&icacls, &args).unwrap();
        }
        let service_sid = rights::current_user_sid().unwrap();
        let user_sid = "S-1-5-32-545";
        lock_folder_with(&icacls, &mut runner, &folder, &service_sid, user_sid).unwrap();
        for args in reset_content_args(&folder).unwrap() {
            runner.run(&icacls, &args).unwrap();
        }
        let expected: HashSet<String> = [
            "S-1-5-18",
            "S-1-5-32-544",
            rights::as_read_back(&service_sid).as_str(),
            user_sid,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let folder_sddl = file_sddl(&folder);
        assert!(folder_sddl.starts_with("D:P"), "{folder_sddl}");
        for path in [&folder, &file] {
            let sddl = file_sddl(path);
            let sids = ace_sids(&sddl);
            assert_eq!(sids.len(), 4, "{sddl}");
            let got: HashSet<String> = sids.into_iter().collect();
            assert_eq!(got, expected, "{sddl}");
        }
    }

    #[test]
    fn the_rights_are_set_on_the_program_folder_and_only_added_elsewhere() {
        let temp = tempdir().unwrap();
        let program_folder = temp.path().join("program");
        fs::create_dir(&program_folder).unwrap();
        fs::write(program_folder.join("llm-mesh-server.exe"), b"program").unwrap();
        fs::create_dir(program_folder.join("config")).unwrap();
        let config_dir = temp.path().join("settings");
        fs::create_dir(&config_dir).unwrap();
        fs::write(config_dir.join("config.json"), b"{}").unwrap();
        fs::create_dir(config_dir.join("parts")).unwrap();
        let icacls = icacls_exe(Path::new(r"C:\Windows"));
        let mut runner = FakeRunner { seen: Vec::new(), fail_after: None };
        lock_folder_with(
            &icacls,
            &mut runner,
            &program_folder,
            "S-1-5-80-1",
            "S-1-5-21-1",
        )
        .unwrap();
        assert!(runner.seen.iter().all(|(exe, _)| exe == &icacls));
        assert_eq!(runner.seen.len(), 2);
        assert_eq!(runner.seen[0].1, reset_folder_args(&program_folder));
        assert_eq!(
            runner.seen[1].1,
            lock_folder_args(&program_folder, "S-1-5-80-1", "S-1-5-21-1")
        );

        lock_contents_with(
            &icacls,
            &mut runner,
            &program_folder,
            &config_dir,
            "S-1-5-80-1",
        )
        .unwrap();
        let contents = &runner.seen[2..];
        assert_eq!(contents[0].1, owner_args(&program_folder));
        let reset_at = contents
            .iter()
            .position(|(_, args)| args.get(1) == Some(&OsString::from("/reset")))
            .expect("the contents are reset");
        let config_at = contents
            .iter()
            .position(|(_, args)| args.first() == Some(&config_dir.as_os_str().to_owned()))
            .expect("the other settings folder is granted");
        assert!(reset_at < config_at);
        assert_eq!(contents[config_at].1[1], OsString::from("/grant:r"));
        let file_grant = contents
            .iter()
            .position(|(_, args)| {
                args.first() == Some(&config_dir.join("config.json").as_os_str().to_owned())
            })
            .expect("the settings file that was there gets its own grant");
        assert_eq!(
            contents[file_grant].1,
            grant_config_file_args(&config_dir.join("config.json"), "S-1-5-80-1")
        );
        assert!(contents.iter().any(|(_, args)| {
            args.first() == Some(&config_dir.join("parts").as_os_str().to_owned())
        }));

        let mut failing = FakeRunner { seen: Vec::new(), fail_after: Some(1) };
        let failure = lock_folder_with(
            &icacls,
            &mut failing,
            &program_folder,
            "S-1-5-80-1",
            "S-1-5-21-1",
        )
        .unwrap_err();
        assert!(failure.changed, "one command had already changed the rights");
        let mut first_fails = FakeRunner { seen: Vec::new(), fail_after: Some(0) };
        let failure = lock_folder_with(
            &icacls,
            &mut first_fails,
            &program_folder,
            "S-1-5-80-1",
            "S-1-5-21-1",
        )
        .unwrap_err();
        assert!(!failure.changed);
    }

    #[test]
    fn removing_takes_the_accounts_rights_from_the_safe_folders() {
        let temp = tempdir().unwrap();
        let program_folder = temp.path().join("program");
        let config_dir = temp.path().join("settings");
        fs::create_dir(&program_folder).unwrap();
        fs::create_dir(&config_dir).unwrap();
        let icacls = icacls_exe(Path::new(r"C:\Windows"));
        let mut runner = FakeRunner { seen: Vec::new(), fail_after: None };
        let folders = vec![program_folder.clone(), config_dir.clone()];
        remove_rights(&icacls, &mut runner, &folders, "S-1-5-80-1").unwrap();
        assert_eq!(runner.seen.len(), 2);
        assert_eq!(runner.seen[0].1.first(), Some(&program_folder.as_os_str().to_owned()));
        assert_eq!(runner.seen[1].1.first(), Some(&config_dir.as_os_str().to_owned()));
        assert!(runner.seen.iter().all(|(_, args)| args[1] == OsString::from("/remove")));
    }

    #[test]
    fn a_folder_with_a_junction_is_skipped_for_the_rights() {
        let temp = tempdir().unwrap();
        let program_folder = temp.path().join("program");
        let config_dir = temp.path().join("settings");
        let target = temp.path().join("target");
        fs::create_dir(&program_folder).unwrap();
        fs::create_dir(&config_dir).unwrap();
        fs::create_dir(&target).unwrap();
        let link = program_folder.join("link");
        let made = std::os::windows::fs::symlink_dir(&target, &link).is_ok()
            || Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&target)
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
        assert!(made, "cannot make a link for the test");
        let (folders, skipped) =
            rights_folders_for_remove(&program_folder, &config_dir, Path::new(r"C:\Windows"));
        assert_eq!(folders, vec![config_dir.clone()]);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].contains(&program_folder.display().to_string()), "{skipped:?}");
        let icacls = icacls_exe(Path::new(r"C:\Windows"));
        let mut runner = FakeRunner { seen: Vec::new(), fail_after: None };
        remove_rights(&icacls, &mut runner, &folders, "S-1-5-80-1").unwrap();
        assert_eq!(runner.seen.len(), 1);
        assert_eq!(runner.seen[0].1.first(), Some(&config_dir.as_os_str().to_owned()));
    }

    #[derive(Default)]
    struct FakeSteps {
        calls: Vec<String>,
        fail_at: Option<String>,
        rights_changed: bool,
        presence: Option<Presence>,
        spec: Option<ServiceSpec>,
        no_links_seen: usize,
        log_path: Option<PathBuf>,
        running_watch: Option<Vec<ServiceState>>,
        watch: Option<Vec<ServiceState>>,
    }

    struct FakeWatch {
        now: Instant,
        at: usize,
        states: Vec<ServiceState>,
    }

    impl FakeWatch {
        fn state(&mut self) -> Result<ServiceState, String> {
            let at = self.at.min(self.states.len().saturating_sub(1));
            self.at += 1;
            Ok(self.states[at])
        }

        fn now(&self) -> Instant {
            self.now
        }

        fn sleep(&mut self, within: Duration) {
            self.now += within;
        }
    }

    impl FakeSteps {
        fn record(&mut self, name: &str) -> Result<(), String> {
            self.calls.push(name.to_owned());
            if self.fail_at.as_deref() == Some(name) {
                Err(format!("failed at {name}"))
            } else {
                Ok(())
            }
        }
    }

    impl Steps for FakeSteps {
        fn elevated(&mut self) -> Result<(), String> {
            self.record("elevated")
        }
        fn presence(&mut self) -> Result<Presence, String> {
            self.record("presence")?;
            Ok(self.presence.unwrap_or(Presence::Absent))
        }
        fn folder_names(&mut self, _folder: &Path) -> Result<(), String> {
            self.record("folder_names")
        }
        fn server_running(&mut self, _dir: &Path) -> Result<(), String> {
            self.record("server_running")
        }
        fn settings_ready(&mut self, _dir: &Path) -> Result<(), String> {
            self.record("settings_ready")
        }
        fn create(&mut self, spec: &ServiceSpec) -> Result<(), String> {
            self.spec = Some(spec.clone());
            self.record("create")
        }
        fn account_sid(&mut self) -> Result<String, String> {
            self.record("account_sid")?;
            Ok("S-1-5-80-1".to_owned())
        }
        fn no_links(&mut self, _folder: &Path) -> Result<(), String> {
            self.no_links_seen += 1;
            self.calls.push("no_links".to_owned());
            if self.no_links_seen == 3 && self.fail_at.as_deref() == Some("no_links_post") {
                return Err("failed at no_links_post".to_owned());
            }
            if self.fail_at.as_deref() == Some("no_links") {
                return Err("failed at no_links".to_owned());
            }
            Ok(())
        }
        fn lock_folder(
            &mut self,
            _folder: &Path,
            _service_sid: &str,
            _user_sid: &str,
        ) -> Result<(), RightsFailure> {
            self.calls.push("lock_folder".to_owned());
            if self.fail_at.as_deref() == Some("lock_folder") {
                Err(RightsFailure {
                    message: "lock folder failed".to_owned(),
                    changed: self.rights_changed,
                })
            } else {
                Ok(())
            }
        }
        fn lock_contents(
            &mut self,
            _program_folder: &Path,
            _config_dir: &Path,
            _service_sid: &str,
        ) -> Result<(), RightsFailure> {
            self.calls.push("lock_contents".to_owned());
            if self.fail_at.as_deref() == Some("lock_contents") {
                Err(RightsFailure {
                    message: "lock contents failed".to_owned(),
                    changed: self.rights_changed,
                })
            } else {
                Ok(())
            }
        }
        fn folder_names_again(&mut self, _folder: &Path) -> Result<(), String> {
            self.record("folder_names_again")
        }
        fn start(&mut self) -> Result<(), String> {
            self.record("start")
        }
        fn wait_running(&mut self, within: Duration, log: &Path) -> Result<(), String> {
            self.record("wait_running")?;
            let Some(states) = self.running_watch.take() else { return Ok(()) };
            let clock = std::rc::Rc::new(std::cell::RefCell::new(FakeWatch {
                now: Instant::now(),
                at: 0,
                states,
            }));
            let (look_clock, now_clock, sleep_clock) =
                (clock.clone(), clock.clone(), clock.clone());
            let note = log.with_file_name(crate::server::update::UPDATE_FILE);
            wait_for_running(
                within,
                &note,
                log,
                move || look_clock.borrow_mut().state(),
                move || now_clock.borrow().now(),
                move |within| sleep_clock.borrow_mut().sleep(within),
            )
        }
        fn wait_stays_running(&mut self, within: Duration, log: &Path) -> Result<(), String> {
            self.log_path = Some(log.to_path_buf());
            self.calls.push("wait_stays_running".to_owned());
            if self.fail_at.as_deref() == Some("wait_stays_running") {
                return Err(stopped_startup_message(log));
            }
            let Some(states) = self.watch.take() else { return Ok(()) };
            let clock = std::rc::Rc::new(std::cell::RefCell::new(FakeWatch {
                now: Instant::now(),
                at: 0,
                states,
            }));
            let (look_clock, now_clock, sleep_clock) =
                (clock.clone(), clock.clone(), clock.clone());
            let note = log.with_file_name(crate::server::update::UPDATE_FILE);
            watch_stays_running(
                within,
                &note,
                log,
                move || look_clock.borrow_mut().state(),
                move || now_clock.borrow().now(),
                move |within| sleep_clock.borrow_mut().sleep(within),
            )
        }
        fn remove_service(&mut self) -> Result<(), String> {
            self.record("remove_service")
        }
    }

    #[test]
    fn install_keeps_the_service_when_its_first_start_hands_over() {
        let temp = tempdir().unwrap();
        let config_dir = temp.path();
        fs::write(
            config_dir.join(crate::server::update::UPDATE_FILE),
            b"{\"from\":\"0.1.0\",\"to\":\"0.2.0\",\"starts\":0}",
        )
        .unwrap();
        let program = PathBuf::from(r"C:\Program Files\LLM Mesh\llm-mesh-server.exe");
        let program_folder = program.parent().unwrap();
        let mut steps = FakeSteps {
            watch: Some(vec![ServiceState::Stopped, ServiceState::Running]),
            ..FakeSteps::default()
        };
        install_steps(&mut steps, &program, program_folder, config_dir, "S-1-5-21-1").unwrap();
        assert!(steps.calls.contains(&"wait_stays_running".to_owned()));
        assert!(!steps.calls.contains(&"remove_service".to_owned()));
    }

    #[test]
    fn install_keeps_the_service_when_the_hand_over_comes_before_wait_running() {
        let temp = tempdir().unwrap();
        let config_dir = temp.path();
        fs::write(
            config_dir.join(crate::server::update::UPDATE_FILE),
            b"{\"from\":\"0.1.0\",\"to\":\"0.2.0\",\"starts\":0}",
        )
        .unwrap();
        let program = PathBuf::from(r"C:\Program Files\LLM Mesh\llm-mesh-server.exe");
        let program_folder = program.parent().unwrap();
        let mut steps = FakeSteps {
            running_watch: Some(vec![ServiceState::Stopped, ServiceState::Running]),
            ..FakeSteps::default()
        };
        install_steps(&mut steps, &program, program_folder, config_dir, "S-1-5-21-1").unwrap();
        assert!(steps.calls.contains(&"wait_running".to_owned()));
        assert!(!steps.calls.contains(&"remove_service".to_owned()));
    }

    #[test]
    fn waiting_for_the_service_to_start_gives_up_after_ninety_seconds_with_the_note() {
        let temp = tempdir().unwrap();
        let note = temp.path().join(crate::server::update::UPDATE_FILE);
        fs::write(&note, b"{\"from\":\"0.1.0\",\"to\":\"0.2.0\",\"starts\":0}").unwrap();
        let log = temp.path().join("server.log");
        let start = Instant::now();
        let clock = std::rc::Rc::new(std::cell::RefCell::new(FakeWatch {
            now: start,
            at: 0,
            states: vec![ServiceState::Stopped],
        }));
        let (look_clock, now_clock, sleep_clock) =
            (clock.clone(), clock.clone(), clock.clone());
        let error = wait_for_running(
            START_WAIT,
            &note,
            &log,
            move || look_clock.borrow_mut().state(),
            move || now_clock.borrow().now(),
            move |within| sleep_clock.borrow_mut().sleep(within),
        )
        .unwrap_err();
        assert!(error.contains("after 90 seconds"), "{error}");
        assert!(error.contains(&log.display().to_string()), "{error}");
        assert_eq!(clock.borrow().now.duration_since(start), HAND_OVER_WAIT);
    }

    #[test]
    fn watching_a_service_that_stays_stopped_for_an_update_gives_up_after_ninety_seconds() {
        let temp = tempdir().unwrap();
        let note = temp.path().join(crate::server::update::UPDATE_FILE);
        fs::write(&note, b"{\"from\":\"0.1.0\",\"to\":\"0.2.0\",\"starts\":0}").unwrap();
        let log = temp.path().join("server.log");
        let start = Instant::now();
        let clock = std::rc::Rc::new(std::cell::RefCell::new(FakeWatch {
            now: start,
            at: 0,
            states: vec![ServiceState::Stopped],
        }));
        let (look_clock, now_clock, sleep_clock) =
            (clock.clone(), clock.clone(), clock.clone());
        let error = watch_stays_running(
            START_STEADY,
            &note,
            &log,
            move || look_clock.borrow_mut().state(),
            move || now_clock.borrow().now(),
            move |within| sleep_clock.borrow_mut().sleep(within),
        )
        .unwrap_err();
        assert!(error.contains("after 90 seconds"), "{error}");
        assert!(error.contains(&log.display().to_string()), "{error}");
        assert_eq!(clock.borrow().now.duration_since(start), HAND_OVER_WAIT);
    }

    #[test]
    fn install_takes_the_service_away_when_it_stops_without_an_update_note() {
        let temp = tempdir().unwrap();
        let config_dir = temp.path();
        let program = PathBuf::from(r"C:\Program Files\LLM Mesh\llm-mesh-server.exe");
        let program_folder = program.parent().unwrap();
        let mut steps = FakeSteps {
            watch: Some(vec![ServiceState::Stopped]),
            ..FakeSteps::default()
        };
        let error =
            install_steps(&mut steps, &program, program_folder, config_dir, "S-1-5-21-1")
                .unwrap_err();
        assert!(error.contains("The service stopped again at once"), "{error}");
        assert!(steps.calls.contains(&"remove_service".to_owned()));
    }

    #[test]
    fn install_runs_the_steps_in_order_and_takes_the_service_away_on_failure() {
        let program = PathBuf::from(r"C:\Program Files\LLM Mesh\llm-mesh-server.exe");
        let program_folder = program.parent().unwrap();
        let config_dir = program_folder.join("config");
        let mut ok = FakeSteps::default();
        install_steps(&mut ok, &program, program_folder, &config_dir, "S-1-5-21-1").unwrap();
        assert_eq!(
            ok.calls,
            vec![
                "elevated",
                "presence",
                "folder_names",
                "server_running",
                "settings_ready",
                "no_links",
                "no_links",
                "create",
                "account_sid",
                "lock_folder",
                "no_links",
                "no_links",
                "folder_names_again",
                "lock_contents",
                "folder_names_again",
                "start",
                "wait_running",
                "wait_stays_running",
            ]
        );
        assert_eq!(ok.log_path, Some(config_dir.join("server.log")));
        let spec = ok.spec.expect("the service was made");
        assert_eq!(spec.program, program);
        assert_eq!(
            shown(&spec.args),
            strings(&[
                "service-run",
                "--user",
                "S-1-5-21-1",
                "--config-dir",
                r"C:\Program Files\LLM Mesh\config",
            ])
        );

        let mut not_elevated = FakeSteps {
            fail_at: Some("elevated".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut not_elevated, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("failed at elevated"), "{error}");
        assert!(!not_elevated.calls.contains(&"presence".to_owned()));

        for (presence, expected) in [
            (Presence::Present, "already installed"),
            (Presence::Removing, "not finished removing"),
        ] {
            let mut steps = FakeSteps { presence: Some(presence), ..FakeSteps::default() };
            let error =
                install_steps(&mut steps, &program, program_folder, &config_dir, "S-1-5-21-1")
                    .unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert!(!steps.calls.contains(&"create".to_owned()));
        }

        let mut create_fails = FakeSteps {
            fail_at: Some("create".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut create_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("failed at create"), "{error}");
        assert!(!create_fails.calls.contains(&"start".to_owned()));

        let mut lock_folder_fails = FakeSteps {
            fail_at: Some("lock_folder".to_owned()),
            rights_changed: true,
            ..FakeSteps::default()
        };
        let error = install_steps(&mut lock_folder_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("lock folder failed"), "{error}");
        assert!(error.contains("rights stay changed"), "{error}");
        assert!(lock_folder_fails.calls.contains(&"remove_service".to_owned()));
        assert!(!lock_folder_fails.calls.contains(&"start".to_owned()));

        let mut lock_contents_fails = FakeSteps {
            fail_at: Some("lock_contents".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut lock_contents_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("lock contents failed"), "{error}");
        assert!(error.contains("rights stay changed"), "{error}");
        assert!(lock_contents_fails.calls.contains(&"remove_service".to_owned()));
        assert!(!lock_contents_fails.calls.contains(&"start".to_owned()));

        let mut wait_fails = FakeSteps {
            fail_at: Some("wait_running".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut wait_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("failed at wait_running"), "{error}");
        assert!(wait_fails.calls.contains(&"remove_service".to_owned()));
        assert!(error.contains("rights stay changed"), "{error}");

        let mut steady_fails = FakeSteps {
            fail_at: Some("wait_stays_running".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut steady_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert_eq!(
            error,
            r"The service stopped again at once. See C:\Program Files\LLM Mesh\config\server.log. The folder's rights stay changed."
        );
        assert!(steady_fails.calls.contains(&"remove_service".to_owned()));

        let mut link_fails = FakeSteps {
            fail_at: Some("no_links".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut link_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("failed at no_links"), "{error}");
        assert!(!link_fails.calls.contains(&"remove_service".to_owned()));
        assert!(!link_fails.calls.contains(&"create".to_owned()), "{:?}", link_fails.calls);

        let mut link_after_lock_fails = FakeSteps {
            fail_at: Some("no_links_post".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(
            &mut link_after_lock_fails,
            &program,
            program_folder,
            &config_dir,
            "S-1-5-21-1",
        )
        .unwrap_err();
        assert!(error.contains("failed at no_links_post"), "{error}");
        assert!(link_after_lock_fails.calls.contains(&"remove_service".to_owned()));
        assert!(error.contains("rights stay changed"), "{error}");

        let mut names_fails = FakeSteps {
            fail_at: Some("folder_names_again".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut names_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("failed at folder_names_again"), "{error}");
        assert!(names_fails.calls.contains(&"remove_service".to_owned()));
        assert!(error.contains("rights stay changed"), "{error}");

        let mut folder_fails = FakeSteps {
            fail_at: Some("folder_names".to_owned()),
            ..FakeSteps::default()
        };
        let error = install_steps(&mut folder_fails, &program, program_folder, &config_dir, "S-1-5-21-1")
            .unwrap_err();
        assert!(error.contains("failed at folder_names"), "{error}");
        assert!(!folder_fails.calls.contains(&"remove_service".to_owned()));
    }
}
