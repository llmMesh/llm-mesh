//! One copy of the app at a time for one settings folder: a second one shows the window of the
//! first and ends. Windows finds that window by process id; Linux asks the first copy over a Unix
//! socket in the folder, handing over the desktop's activation token.

#[cfg(all(target_os = "linux", any(feature = "window", test)))]
mod socket;

use std::fs::{self, TryLockError};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use crate::app_name;
use crate::file_lock::FileLock;
#[cfg(all(target_os = "linux", feature = "window"))]
pub use socket::Request;
#[cfg(all(target_os = "linux", any(feature = "window", test)))]
pub use socket::show_window;

/// Whoever has it locked is the copy that runs with the settings folder it is in. It stays there.
const LOCK_FILE: &str = "app.lock";
/// The process id of that copy. In a file of its own: Windows lets nobody read a locked one.
const ID_FILE: &str = "app.pid";
/// How long until a copy that found neither a free folder nor a window looks again.
const TRY_EVERY: Duration = Duration::from_millis(100);

/// Keeps other copies out while it is there.
pub struct Instance {
    _lock: Option<FileLock>,
    /// Where this copy listens for a second one.
    #[cfg(all(target_os = "linux", any(feature = "window", test)))]
    dir: std::path::PathBuf,
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub enum Start {
    /// This copy is to run. Without an `Instance` nothing keeps others out.
    First(Option<Instance>),
    /// Another copy runs, and its window was brought to the front.
    Shown,
    /// A server runs with these settings.
    ServerRuns,
}

/// Which copy has the settings folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Window,
    Server,
}

/// The sentence for the other copy that has the settings folder `dir`.
pub const SERVER_IN_USE: &str =
    "The server is using these settings. Stop it first, with: llm-mesh-server stop";

impl Holder {
    pub fn sentence(self, dir: &Path) -> String {
        match self {
            Holder::Window => {
                format!("The app with a window is using the settings in {}.", dir.display())
            }
            Holder::Server => SERVER_IN_USE.to_owned(),
        }
    }
}

/// Writes this copy's id, with a mark for a server.
fn record_id(id_path: &Path, holder: Holder) {
    let id = match holder {
        Holder::Window => std::process::id().to_string(),
        Holder::Server => format!("{} server", std::process::id()),
    };
    if let Err(e) = fs::write(id_path, id) {
        // This copy runs all the same. The next one waits in vain, and starts too.
        eprintln!("instance: cannot write {}: {e}", id_path.display());
    }
}

/// What is in `app.pid`, as the id and kind of the copy that wrote it.
fn read_id(id_path: &Path) -> Option<(u32, Holder)> {
    let text = fs::read_to_string(id_path).ok()?;
    let text = text.trim();
    if let Some(id) = text.strip_suffix(" server") {
        let id = id.trim().parse().ok()?;
        return Some((id, Holder::Server));
    }
    let id = text.parse().ok()?;
    Some((id, Holder::Window))
}

/// Which copy has the settings folder `dir`, if one does.
pub fn holder(dir: &Path) -> Option<Holder> {
    let lock_path = dir.join(LOCK_FILE);
    if !lock_path.exists() {
        return None;
    }
    match FileLock::take(&lock_path) {
        Ok(lock) => {
            drop(lock);
            None
        }
        Err(TryLockError::WouldBlock) => read_id(&dir.join(ID_FILE)).map(|(_, holder)| holder),
        Err(TryLockError::Error(_)) => None,
    }
}

/// The lock on a settings folder, held while its settings are copied out of it.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub struct CopyLock {
    _lock: FileLock,
}

/// What taking the lock of a settings folder for copying its settings out found.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub enum Copying {
    /// No copy has the folder. Hold this while copying.
    Free(CopyLock),
    /// Another copy has the folder; which kind, when it can be told.
    Held(Option<Holder>),
    /// The lock file cannot be opened. Copy without it.
    Unlocked,
}

/// Takes the lock of the settings folder `dir` for copying its settings out, holding it as long
/// as the result is. Makes the lock file when it is missing.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn take_for_copy(dir: &Path) -> Copying {
    let lock_path = dir.join(LOCK_FILE);
    match FileLock::take(&lock_path) {
        Ok(lock) => Copying::Free(CopyLock { _lock: lock }),
        Err(TryLockError::WouldBlock) => {
            Copying::Held(read_id(&dir.join(ID_FILE)).map(|(_, holder)| holder))
        }
        Err(TryLockError::Error(error)) => {
            eprintln!("instance: cannot use {}: {error}", lock_path.display());
            Copying::Unlocked
        }
    }
}

/// Takes the settings folder for a server, waiting up to `wait` for another copy to close.
/// On the holder that is there when it gives up.
pub fn start_server(dir: &Path, wait: Duration) -> Result<Instance, Holder> {
    let (lock_path, id_path) = (dir.join(LOCK_FILE), dir.join(ID_FILE));
    let until = Instant::now() + wait;
    let mut holder = None;
    loop {
        match FileLock::take(&lock_path) {
            Ok(lock) => {
                record_id(&id_path, Holder::Server);
                return Ok(Instance {
                    _lock: Some(lock),
                    #[cfg(all(target_os = "linux", any(feature = "window", test)))]
                    dir: dir.to_path_buf(),
                });
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => {
                eprintln!("instance: cannot use {}: {e}", lock_path.display());
                record_id(&id_path, Holder::Server);
                return Ok(Instance {
                    _lock: None,
                    #[cfg(all(target_os = "linux", any(feature = "window", test)))]
                    dir: dir.to_path_buf(),
                });
            }
        }
        // Until the other copy has written its id, this is the one of a copy before it, or none.
        if let Some((_, found)) = read_id(&id_path) {
            holder = Some(found);
        }
        if Instant::now() >= until {
            return Err(holder.unwrap_or(Holder::Window));
        }
        thread::sleep(TRY_EVERY);
    }
}

/// Decides whether this copy is to run with the settings folder `dir`. `show` is given the other
/// copy's id, brings its window to the front, and says whether it has one. A copy without a window
/// is about to have one, or closing: that is waited for, up to `wait`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn start(dir: &Path, show: impl FnMut(u32) -> bool, wait: Duration) -> Start {
    start_with(dir, show, wait, thread::sleep)
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn start_with(
    dir: &Path,
    mut show: impl FnMut(u32) -> bool,
    wait: Duration,
    mut pause: impl FnMut(Duration),
) -> Start {
    let (lock_path, id_path) = (dir.join(LOCK_FILE), dir.join(ID_FILE));
    let until = Instant::now() + wait;
    let mut server_id = None;
    loop {
        match FileLock::take(&lock_path) {
            Ok(lock) => {
                record_id(&id_path, Holder::Window);
                return Start::First(Some(Instance {
                    _lock: Some(lock),
                    #[cfg(all(target_os = "linux", any(feature = "window", test)))]
                    dir: dir.to_path_buf(),
                }));
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => {
                eprintln!("instance: cannot use {}: {e}", lock_path.display());
                return Start::First(None);
            }
        }
        // A server's id is taken only after it is read twice, with another copy's lock held both
        // times, so that a stale file cannot name a server that has ended.
        match read_id(&id_path) {
            Some((id, Holder::Server)) => {
                if server_id == Some(id) {
                    return Start::ServerRuns;
                }
                let changed = server_id.replace(id).is_some();
                if !changed || Instant::now() < until {
                    pause(TRY_EVERY);
                    continue;
                }
            }
            Some((id, Holder::Window)) => {
                server_id = None;
                if show(id) {
                    return Start::Shown;
                }
            }
            None => server_id = None,
        }
        if Instant::now() >= until {
            eprintln!("instance: another copy runs and has no window, starting beside it");
            return Start::First(None);
        }
        pause(TRY_EVERY);
    }
}

/// Brings the window of the copy that runs with the settings folder `dir` to the front, and says
/// whether it has one. On Windows that is the process `id`.
#[cfg(windows)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn show_window(_dir: &Path, id: u32) -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
    };
    use windows_sys::core::BOOL;

    struct Search {
        id: u32,
        found: Option<HWND>,
    }

    /// Whether `window` is what `id` stands for. The title counts because Windows gives the id of
    /// a program that has ended to another one, whose windows are none of ours.
    fn is_ours(window: HWND, id: u32) -> bool {
        let (mut owner, mut title) = (0, [0; 64]);
        // SAFETY: these calls take any window handle, even of a window that is gone. The pointers
        // are to live values that can be written, and the length is that of `title`.
        let (visible, length) = unsafe {
            GetWindowThreadProcessId(window, &mut owner);
            (IsWindowVisible(window), GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32))
        };
        owner == id
            && visible != 0
            && String::from_utf16_lossy(&title[..length as usize]) == app_name::DISPLAY
    }

    /// Ends the search with the first window that is ours.
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the pointer given to `EnumWindows` below, which calls this only
        // before it returns, one window at a time. Nothing else uses the value meanwhile.
        let search = unsafe { &mut *(search as *mut Search) };
        if is_ours(window, search.id) {
            search.found = Some(window);
        }
        search.found.is_none().into()
    }

    let mut search = Search { id, found: None };
    // SAFETY: `look` has the signature asked for, and `search` outlives the call.
    unsafe { EnumWindows(Some(look), &raw mut search as LPARAM) };
    let Some(window) = search.found else { return false };
    // SAFETY: these calls take any window handle, even of a window that is gone. None of them
    // waits for the other program, which may be busy.
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        // If Windows refuses, the window's button in the taskbar blinks.
        SetForegroundWindow(window);
    }
    true
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    /// Longer than any of these takes.
    pub(super) const PATIENCE: Duration = Duration::from_secs(20);

    fn no_window(_: u32) -> bool {
        false
    }

    fn unasked(_: u32) -> bool {
        panic!("nothing is there to be shown")
    }

    /// The first copy with `dir`, which must get it.
    pub(super) fn first(dir: &Path) -> Instance {
        match start(dir, unasked, PATIENCE) {
            Start::First(Some(instance)) => instance,
            Start::First(None) => panic!("no lock"),
            Start::Shown => panic!("another copy was shown"),
            Start::ServerRuns => panic!("a server was found"),
        }
    }

    #[test]
    fn the_first_copy_starts() {
        let temp = tempdir().unwrap();
        // The settings folder of a new user is not there yet.
        let _first = first(&temp.path().join("settings"));
    }

    #[test]
    fn another_folder_is_another_copy() {
        let (one, other) = (tempdir().unwrap(), tempdir().unwrap());
        let _one = first(one.path());
        let _other = first(other.path());
    }

    #[test]
    fn a_second_copy_shows_the_first() {
        let dir = tempdir().unwrap();
        let _first = first(dir.path());
        let mut shown = Vec::new();
        let second = start(
            dir.path(),
            |id| {
                shown.push(id);
                true
            },
            PATIENCE,
        );
        assert!(matches!(second, Start::Shown));
        assert_eq!(shown, [std::process::id()]);
    }

    #[test]
    fn a_copy_that_is_closing_is_waited_for() {
        let dir = tempdir().unwrap();
        let closing = first(dir.path());
        let closed = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(closing);
        });
        let next = start(dir.path(), no_window, PATIENCE);
        assert!(matches!(next, Start::First(Some(_))));
        closed.join().unwrap();
    }

    #[test]
    fn a_copy_without_a_window_does_not_keep_the_next_one_out() {
        let dir = tempdir().unwrap();
        let _first = first(dir.path());
        let wait = Duration::from_millis(300);
        let begun = Instant::now();
        let next = start(dir.path(), no_window, wait);
        assert!(matches!(next, Start::First(None)));
        assert!(begun.elapsed() >= wait);
    }

    #[test]
    fn a_folder_that_cannot_be_locked_does_not_keep_the_app_from_starting() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(matches!(start(&file, unasked, PATIENCE), Start::First(None)));
    }

    #[test]
    fn a_left_over_file_means_nothing() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join(LOCK_FILE), "").unwrap();
        fs::write(dir.path().join(ID_FILE), "4").unwrap();
        let _first = first(dir.path());
        // The id is the new one's.
        let mut shown = 0;
        let second = start(
            dir.path(),
            |id| {
                shown = id;
                true
            },
            PATIENCE,
        );
        assert!(matches!(second, Start::Shown));
        assert_eq!(shown, std::process::id());
    }

    #[test]
    fn an_id_that_is_none_is_no_window() {
        let dir = tempdir().unwrap();
        let _first = first(dir.path());
        for id in ["", "none", "-1"] {
            fs::write(dir.path().join(ID_FILE), id).unwrap();
            assert!(matches!(start(dir.path(), unasked, Duration::ZERO), Start::First(None)));
        }
    }

    #[test]
    fn a_process_without_a_window_has_none_to_show() {
        let dir = tempdir().unwrap();
        assert!(!show_window(dir.path(), std::process::id()));
    }

    #[test]
    fn a_server_writes_its_id_and_kind() {
        let dir = tempdir().unwrap();
        let _server = start_server(dir.path(), PATIENCE).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join(ID_FILE)).unwrap(),
            format!("{} server", std::process::id())
        );
    }

    #[test]
    fn a_window_file_has_no_server_mark() {
        let dir = tempdir().unwrap();
        let _window = first(dir.path());
        assert_eq!(
            fs::read_to_string(dir.path().join(ID_FILE)).unwrap(),
            std::process::id().to_string()
        );
    }

    #[test]
    fn a_window_ends_when_a_server_runs() {
        let dir = tempdir().unwrap();
        let _server = start_server(dir.path(), PATIENCE).unwrap();
        assert!(matches!(start(dir.path(), unasked, PATIENCE), Start::ServerRuns));
    }

    #[test]
    fn a_server_that_stays_ends_the_window_even_with_no_wait() {
        let dir = tempdir().unwrap();
        let _server = start_server(dir.path(), PATIENCE).unwrap();
        let begun = Instant::now();
        assert!(matches!(start(dir.path(), unasked, Duration::ZERO), Start::ServerRuns));
        assert!(begun.elapsed() >= TRY_EVERY);
    }

    #[test]
    fn a_stale_server_id_replaced_by_a_window_leads_to_that_window() {
        const WINDOW_ID: u32 = 4242;
        let dir = tempdir().unwrap();
        let _window = first(dir.path());
        let id_file = dir.path().join(ID_FILE);
        fs::write(&id_file, format!("{WINDOW_ID} server")).unwrap();
        let mut shown = 0;
        let outcome = start_with(
            dir.path(),
            |id| {
                shown = id;
                true
            },
            PATIENCE,
            |duration| {
                fs::write(&id_file, WINDOW_ID.to_string()).unwrap();
                thread::sleep(duration);
            },
        );
        assert!(matches!(outcome, Start::Shown));
        assert_eq!(shown, WINDOW_ID);
    }

    #[test]
    fn a_server_starts_when_the_window_closes() {
        let dir = tempdir().unwrap();
        let window = first(dir.path());
        let closed = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(window);
        });
        let _server = start_server(dir.path(), PATIENCE).unwrap();
        closed.join().unwrap();
    }

    #[test]
    fn a_server_waits_for_a_window_then_names_it() {
        let dir = tempdir().unwrap();
        let _window = first(dir.path());
        let wait = Duration::from_millis(300);
        let begun = Instant::now();
        let holder = match start_server(dir.path(), wait) {
            Err(holder) => holder,
            Ok(_) => panic!("a server started beside a window"),
        };
        assert_eq!(holder, Holder::Window);
        assert!(begun.elapsed() >= wait);
    }

    #[test]
    fn a_server_waits_for_a_server_then_names_it() {
        let dir = tempdir().unwrap();
        let _server = start_server(dir.path(), PATIENCE).unwrap();
        let wait = Duration::from_millis(300);
        let begun = Instant::now();
        let holder = match start_server(dir.path(), wait) {
            Err(holder) => holder,
            Ok(_) => panic!("a second server started"),
        };
        assert_eq!(holder, Holder::Server);
        assert!(begun.elapsed() >= wait);
    }

    #[test]
    fn each_holder_has_its_sentence() {
        let dir = Path::new("D:/cfg");
        assert_eq!(
            Holder::Window.sentence(dir),
            "The app with a window is using the settings in D:/cfg."
        );
        assert_eq!(
            Holder::Server.sentence(dir),
            "The server is using these settings. Stop it first, with: llm-mesh-server stop"
        );
    }
}
