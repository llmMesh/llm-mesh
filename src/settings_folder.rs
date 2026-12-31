//! The settings folder: where it is, and whether it can be used.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use mesh_net::{write_private_file, IDENTITY_FILE};

use crate::app_name;
use crate::config::Config;
use crate::core::SavedKey;
use crate::engines::Keys;
use crate::instance::{self, Holder};
use crate::network::file::NetworksFile;
use crate::network::friends::FriendsFile;
use crate::network::names_file::NamesFile;
use crate::private_file::Contents;

/// The note that says to keep the folder private, put in the one that the app makes beside the program.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const KEEP_PRIVATE_FILE: &str = "KEEP PRIVATE.txt";
/// Its text, in a few short lines.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const KEEP_PRIVATE_TEXT: &str = "\
Keep this folder private.
It holds your network codes, engine keys and this machine's identity.
Don't share this folder, or the app together with it.
";
/// The note left in the old per-user folder after its settings were taken over.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const MOVED_FILE: &str = "MOVED.txt";

/// The sentence for `--config-dir` given twice.
pub const CONFIG_DIR_TWICE: &str = "--config-dir is given more than once.";
/// The sentence for `--config-dir` with no folder after it.
pub const CONFIG_DIR_MISSING: &str = "--config-dir needs a folder.";

/// Takes `--config-dir PATH` out of the arguments, wherever it stands.
pub fn with_config_dir(
    args: impl Iterator<Item = OsString>,
) -> Result<(Option<PathBuf>, Vec<OsString>), &'static str> {
    let mut config_dir = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg.to_str() == Some("--config-dir") {
            let path = args.next().ok_or(CONFIG_DIR_MISSING)?;
            if config_dir.replace(PathBuf::from(path)).is_some() {
                return Err(CONFIG_DIR_TWICE);
            }
        } else {
            rest.push(arg);
        }
    }
    Ok((config_dir, rest))
}

/// The settings files that must be readable and sound before the server starts.
const SETTINGS_FILES: [&str; 6] = [
    "config.json",
    "networks.json",
    "engine-keys.json",
    "lan-key.json",
    "friends.json",
    "friend-names.json",
];

/// Where the settings folder was named: the option, the variable, or beside the program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chosen {
    /// `--config-dir PATH`.
    Option(PathBuf),
    /// `LLM_MESH_CONFIG_DIR`.
    Variable(PathBuf),
    /// `config` beside the program's real place.
    Beside(PathBuf),
}

impl Chosen {
    pub fn into_path(self) -> PathBuf {
        match self {
            Chosen::Option(dir) | Chosen::Variable(dir) | Chosen::Beside(dir) => dir,
        }
    }

    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub fn is_beside(&self) -> bool {
        matches!(self, Chosen::Beside(_))
    }
}

/// The option, else `LLM_MESH_CONFIG_DIR`, else `config` beside the program's real place.
pub fn locate(asked: Option<PathBuf>, variable: Option<OsString>, program: &Path) -> Chosen {
    if let Some(dir) = asked {
        return Chosen::Option(dir);
    }
    if let Some(dir) = variable.filter(|dir| !dir.is_empty()) {
        return Chosen::Variable(dir.into());
    }
    let program = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let program = without_verbatim(program);
    let parent = program.parent().unwrap_or_else(|| Path::new(""));
    Chosen::Beside(parent.join("config"))
}

/// The option, else `LLM_MESH_CONFIG_DIR`, else `config` beside the program's real place.
pub fn of(asked: Option<PathBuf>, program: &Path) -> PathBuf {
    let variable = std::env::var_os(app_name::CONFIG_DIR_ENV);
    of_with(asked, variable, program)
}

fn of_with(asked: Option<PathBuf>, variable: Option<OsString>, program: &Path) -> PathBuf {
    locate(asked, variable, program).into_path()
}

/// Makes `path` absolute without resolving links, and without Windows' `\\?\`.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn absolute(path: PathBuf) -> PathBuf {
    match std::path::absolute(&path) {
        Ok(absolute) => without_verbatim(absolute),
        Err(error) => {
            eprintln!("settings: cannot make {} absolute: {error}", path.display());
            path
        }
    }
}

/// Where the app with a window keeps its settings.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowFolder {
    pub dir: PathBuf,
    /// Why the per-user folder is used instead of the one beside the program.
    pub fallback: Option<String>,
    /// The `--config-dir` given, made absolute, to pass on after an update.
    pub option: Option<PathBuf>,
}

/// Finds and prepares the settings folder of the app with a window. A chosen folder is prepared
/// or refused; the folder beside the program falls back to `per_user`. A folder beside the
/// program that the app makes gets `KEEP PRIVATE.txt`, and when it has none of the settings yet
/// it takes over those of an older version from the per-user folder.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn for_window(
    asked: Option<PathBuf>,
    variable: Option<OsString>,
    program: &Path,
    per_user: impl FnOnce() -> PathBuf,
) -> Result<WindowFolder, String> {
    for_window_with(asked, variable, program, per_user, write_private_file)
}

#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn for_window_with(
    asked: Option<PathBuf>,
    variable: Option<OsString>,
    program: &Path,
    per_user: impl FnOnce() -> PathBuf,
    write: impl Fn(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<WindowFolder, String> {
    let chosen = locate(asked, variable, program);
    let beside = chosen.is_beside();
    let (dir, option) = match chosen {
        Chosen::Option(dir) => {
            let dir = absolute(dir);
            (dir.clone(), Some(dir))
        }
        Chosen::Variable(dir) => (absolute(dir), None),
        Chosen::Beside(dir) => (dir, None),
    };
    if beside {
        match prepare_created(&dir) {
            Ok(made) => {
                if made {
                    write_keep_private(&dir);
                }
                if has_settings(&dir) {
                    return Ok(WindowFolder { dir, fallback: None, option });
                }
                let old = per_user();
                take_old_settings(dir, old, option, write)
            }
            Err(why) => Ok(WindowFolder { dir: per_user(), fallback: Some(why), option }),
        }
    } else {
        prepare(&dir)?;
        Ok(WindowFolder { dir, fallback: None, option })
    }
}

/// The files that make a folder one of settings: the settings files and the identity.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn settings_files() -> impl Iterator<Item = &'static str> {
    SETTINGS_FILES.into_iter().chain(std::iter::once(IDENTITY_FILE))
}

/// Whether `dir` has any of the files that make it a folder of settings.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn has_settings(dir: &Path) -> bool {
    settings_files().any(|name| dir.join(name).exists())
}

/// Takes the settings of an older version from `old` into `dir`, which has none yet, unless `old`
/// is in use by a window, belongs to a server, or has `MOVED.txt`. A failure leaves `dir` as it
/// was and uses `old` with the reason.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn take_old_settings(
    dir: PathBuf,
    old: PathBuf,
    option: Option<PathBuf>,
    write: impl Fn(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<WindowFolder, String> {
    let is_to_be_taken =
        || !has_settings(&dir) && has_settings(&old) && !old.join(MOVED_FILE).exists();
    if !is_to_be_taken() {
        return Ok(WindowFolder { dir, fallback: None, option });
    }
    // Two starts at once, as after an impatient second double-click: one of them takes the settings
    // over. The other must not run with the old folder meanwhile, for both would have one identity.
    // It goes on with this folder, and waits there for the lock like any second copy.
    let _ours = match instance::take_for_copy(&dir) {
        instance::Copying::Free(lock) => Some(lock),
        instance::Copying::Held(_) => {
            return Ok(WindowFolder { dir, fallback: None, option });
        }
        instance::Copying::Unlocked => None,
    };
    // The other one may have been done just before.
    if !is_to_be_taken() {
        return Ok(WindowFolder { dir, fallback: None, option });
    }
    let _theirs = match instance::take_for_copy(&old) {
        instance::Copying::Free(lock) => Some(lock),
        instance::Copying::Held(Some(Holder::Server)) => {
            return Ok(WindowFolder { dir, fallback: None, option });
        }
        instance::Copying::Held(_) => {
            let reason = format!(
                "The settings in {} are in use by another copy of the app. Close it and start again.",
                old.display()
            );
            return Ok(WindowFolder { dir: old, fallback: Some(reason), option });
        }
        instance::Copying::Unlocked => None,
    };
    let mut contents = Vec::new();
    for name in settings_files() {
        let path = old.join(name);
        match fs::read(&path) {
            Ok(bytes) => contents.push((name, bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                let reason = cannot_take(&old, &path, &error);
                return Ok(WindowFolder { dir: old, fallback: Some(reason), option });
            }
        }
    }
    if contents.is_empty() {
        return Ok(WindowFolder { dir, fallback: None, option });
    }
    let mut written = Vec::new();
    for (name, bytes) in &contents {
        let path = dir.join(name);
        if let Err(error) = write(&path, bytes) {
            let _ = fs::remove_file(&path);
            for path in &written {
                let _ = fs::remove_file(path);
            }
            let reason = cannot_take(&old, &path, &error);
            return Ok(WindowFolder { dir: old, fallback: Some(reason), option });
        }
        written.push(path);
    }
    write_moved(&old, &dir);
    eprintln!(
        "settings: took over the settings from {} into {}",
        old.display(),
        dir.display()
    );
    Ok(WindowFolder { dir, fallback: None, option })
}

/// The reason for using the old settings folder when they could not be taken over.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn cannot_take(old: &Path, file: &Path, why: impl std::fmt::Display) -> String {
    format!(
        "The settings in {} could not be taken over: {}: {why}. They were left as they are.",
        old.display(),
        file.display()
    )
}

/// Writes the note into the old folder that says the settings are kept beside the program now. A
/// failure is only logged.
///
/// The note keeps a second copy of the app, in another folder, from taking the same `identity.key`
/// from the old folder: two copies with one identity push each other out.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn write_moved(old: &Path, beside: &Path) {
    let path = old.join(MOVED_FILE);
    let text = format!(
        "The app now keeps its settings beside the program, in {}.\n\
         The files here are the old ones and are not read any more. They can be deleted.\n\
         They hold your network codes: keep this folder private.\n",
        beside.display()
    );
    if let Err(error) = fs::write(&path, text) {
        eprintln!("settings: cannot write {}: {error}", path.display());
    }
}

/// Writes the note that says to keep the folder private. A failure is only logged.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
fn write_keep_private(dir: &Path) {
    let path = dir.join(KEEP_PRIVATE_FILE);
    if let Err(error) = fs::write(&path, KEEP_PRIVATE_TEXT) {
        eprintln!("settings: cannot write {}: {error}", path.display());
    }
}

/// Without the `\\?\` that Windows puts before a canonical path.
pub(crate) fn without_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(not(windows))]
    {
        path
    }
    #[cfg(windows)]
    {
        let shortened = path.to_str().and_then(|text| {
            if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
                return Some(PathBuf::from(format!(r"\\{unc}")));
            }
            let rest = text.strip_prefix(r"\\?\")?;
            (rest.as_bytes().get(1) == Some(&b':')).then(|| PathBuf::from(rest))
        });
        shortened.unwrap_or(path)
    }
}

/// Makes the folder when it is not there, closed to others as when it is made, and checks that it
/// can be written to. Enough for the lock and the control channel, before the update checks the
/// settings.
pub fn prepare(dir: &Path) -> Result<(), String> {
    prepare_created(dir).map(drop)
}

/// The same as [`prepare`], and says whether the folder was made.
pub fn prepare_created(dir: &Path) -> Result<bool, String> {
    prepare_with(dir, make_private)
}

fn prepare_with(
    dir: &Path,
    close: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    let existed = match fs::metadata(dir) {
        Ok(metadata) if metadata.is_dir() => true,
        Ok(_) => {
            return Err(cannot_use(dir, "it is not a folder"));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(cannot_use(dir, &error)),
    };
    if !existed {
        fs::create_dir_all(dir).map_err(|error| cannot_use(dir, &error))?;
        if let Err(why) = close(dir) {
            let _ = fs::remove_dir(dir);
            return Err(why);
        }
    }
    check_writable(dir)?;
    Ok(!existed)
}

/// Makes the folder private when it makes it, checks that it can be written to, and checks each
/// settings file that is there.
pub fn make_ready(dir: &Path) -> Result<(), String> {
    prepare(dir)?;
    check_settings(dir)
}

/// Names the settings folder and the option that changes it.
fn cannot_use(dir: &Path, why: impl std::fmt::Display) -> String {
    format!(
        "Cannot use the settings folder {}: {why}. Give another folder with --config-dir PATH.",
        dir.display()
    )
}

/// A folder that the server makes is for its user only.
fn make_private(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|error| cannot_use(dir, &error))?;
    }
    #[cfg(windows)]
    protect(dir)?;
    Ok(())
}

/// Writes a file once and removes it, to know that the folder can be written to.
fn check_writable(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    fs::write(&probe, b"").map_err(|error| cannot_use(dir, &error))?;
    fs::remove_file(&probe).map_err(|error| cannot_use(dir, &error))?;
    Ok(())
}

/// Checks every settings file that is there, without touching any of them.
fn check_settings(dir: &Path) -> Result<(), String> {
    for name in SETTINGS_FILES {
        let path = dir.join(name);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(unusable(&path, &error)),
        };
        let sound = match name {
            "config.json" => serde_json::from_slice::<Config>(&bytes).map(|_| ()).map_err(|error| {
                format!("line {}, column {} is not as it should be", error.line(), error.column())
            }),
            "networks.json" => NetworksFile::read(&bytes).map(|_| ()),
            "engine-keys.json" => Keys::read(&bytes).map(|_| ()),
            "lan-key.json" => SavedKey::read(&bytes).map(|_| ()),
            "friends.json" => FriendsFile::read(&bytes).map(|_| ()),
            "friend-names.json" => NamesFile::read(&bytes).map(|_| ()),
            _ => Ok(()),
        };
        sound.map_err(|why| unusable(&path, why))?;
    }
    Ok(())
}

fn unusable(path: &Path, why: impl std::fmt::Display) -> String {
    format!("Cannot read the settings file {}: {why}. It was left as it is.", path.display())
}

/// Closes a folder that the server makes to this user, administrators and SYSTEM, inherited by
/// what is in it.
#[cfg(windows)]
fn protect(dir: &Path) -> Result<(), String> {
    let sid = crate::rights::current_user_sid().map_err(|why| cannot_use(dir, why))?;
    let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})");
    set_dacl(dir, &sddl).map_err(|why| cannot_use(dir, why))
}

#[cfg(windows)]
fn set_dacl(dir: &Path, sddl: &str) -> Result<(), String> {
    use windows_sys::Win32::Security::Authorization::{SE_FILE_OBJECT, SetNamedSecurityInfoW};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let descriptor = crate::rights::Descriptor::from_sddl(sddl)
        .map_err(|why| format!("cannot make the rights: {why}"))?;
    let dacl = descriptor.dacl().map_err(|why| why.to_string())?;
    let dir = wide(dir.as_os_str());
    // SAFETY: `descriptor` is alive while `dacl` is used.
    let code = unsafe {
        SetNamedSecurityInfoW(
            dir.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        )
    };
    if code != 0 {
        return Err(format!(
            "cannot set the rights: {}",
            std::io::Error::from_raw_os_error(code as i32)
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.encode_wide().chain(std::iter::once(0)).collect()
}



#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::OsString;
    use std::fs;
    use std::io;
    use std::time::Duration;

    use tempfile::tempdir;

    use super::*;
    use crate::config::Config;
    use crate::engines::Keys;
    use crate::file_lock::FileLock;
    use crate::instance::{self, Start};
    use crate::network::file::NetworksFile;
    use crate::network::friends::FriendsFile;
    use crate::network::names_file::NamesFile;
    use crate::private_file::Contents;
    use crate::proxy::LanKey;

    fn valid(name: &str) -> Vec<u8> {
        match name {
            "config.json" => serde_json::to_vec_pretty(&Config::defaults()).unwrap(),
            "networks.json" => NetworksFile::default().written().unwrap(),
            "engine-keys.json" => Keys::default().written().unwrap(),
            "lan-key.json" => format!("{{\"key\":\"{}\"}}", LanKey::new().unwrap().reveal()).into_bytes(),
            "friends.json" => FriendsFile::default().written().unwrap(),
            "friend-names.json" => NamesFile::default().written().unwrap(),
            other => panic!("no settings file {other}"),
        }
    }

    #[test]
    fn the_folder_is_the_option_then_the_variable_then_beside_the_program() {
        let temp = tempdir().unwrap();
        let program = temp.path().join("bin").join("llm-mesh-server");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        let option = temp.path().join("option");
        let variable = temp.path().join("variable");
        assert_eq!(
            of_with(Some(option.clone()), Some(variable.clone().into()), &program),
            option
        );
        assert_eq!(of_with(None, Some(variable.clone().into()), &program), variable);
        // The folder for temporary files may be named in short, as in `C:\Users\SOMEON~1`.
        let folder = without_verbatim(fs::canonicalize(program.parent().unwrap()).unwrap());
        let beside = folder.join("config");
        assert_eq!(of_with(None, Some(OsString::new()), &program), beside);
        assert_eq!(of_with(None, None, &program), beside);
        let walked = program.parent().unwrap().join("..").join("bin").join("llm-mesh-server");
        assert_eq!(of_with(None, None, &walked), beside);
    }

    #[test]
    fn a_folder_that_cannot_be_closed_is_taken_away() {
        let temp = tempdir().unwrap();
        let parent = temp.path().join("parent");
        let dir = parent.join("settings");
        let error = prepare_with(&dir, |_| Err("it cannot be closed".into()))
            .expect_err("a folder that is not closed was accepted");
        assert!(error.contains("it cannot be closed"), "{error}");
        assert!(!dir.exists());
        assert!(parent.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_path_that_is_not_unicode_is_left_as_it_is() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let wide: Vec<u16> =
            r"\\?\C:\".encode_utf16().chain(std::iter::once(0xd800)).collect();
        let path = PathBuf::from(OsString::from_wide(&wide));
        assert_eq!(without_verbatim(path.clone()), path);
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_unicode_is_left_as_it_is() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let path = PathBuf::from(OsString::from_vec(vec![b'/', 0xff]));
        assert_eq!(without_verbatim(path.clone()), path);
    }

    #[test]
    fn all_six_sound_files_are_accepted() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("settings");
        fs::create_dir(&dir).unwrap();
        for name in SETTINGS_FILES {
            fs::write(dir.join(name), valid(name)).unwrap();
        }
        make_ready(&dir).unwrap();
    }

    #[test]
    fn each_damaged_file_is_named_and_left_as_it_was() {
        for name in SETTINGS_FILES {
            let temp = tempdir().unwrap();
            let dir = temp.path().join("settings");
            fs::create_dir(&dir).unwrap();
            let path = dir.join(name);
            let damaged = b"{ not json";
            fs::write(&path, damaged).unwrap();
            let error = make_ready(&dir).expect_err(name);
            assert!(error.contains(name), "{error}");
            assert_eq!(fs::read(&path).unwrap(), damaged, "{name}");
            assert!(!dir.join(format!("{name}.bad")).exists(), "{name}");
        }
    }

    #[test]
    fn each_unreadable_file_is_named_and_left_as_it_was() {
        for name in SETTINGS_FILES {
            let temp = tempdir().unwrap();
            let dir = temp.path().join("settings");
            fs::create_dir(&dir).unwrap();
            let path = dir.join(name);
            let sound = valid(name);
            fs::write(&path, &sound).unwrap();
            while_unreadable(&path, || {
                let error = make_ready(&dir).expect_err(name);
                assert!(error.contains(name), "{error}");
            });
            assert_eq!(fs::read(&path).unwrap(), sound, "{name}");
        }
    }

    #[test]
    fn a_file_in_place_of_the_folder_is_named_with_the_option() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("settings");
        let bytes = b"not a folder";
        fs::write(&path, bytes).unwrap();
        let error = make_ready(&path).expect_err("a file was taken for a folder");
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert!(error.contains("--config-dir"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn a_folder_that_cannot_be_made_is_named_with_the_option() {
        let temp = tempdir().unwrap();
        let blocker = temp.path().join("file");
        fs::write(&blocker, "").unwrap();
        let dir = blocker.join("settings");
        let error = make_ready(&dir).expect_err("a folder was made under a file");
        assert!(error.contains(&dir.display().to_string()), "{error}");
        assert!(error.contains("--config-dir"), "{error}");
    }

    #[test]
    fn a_folder_that_cannot_be_written_to_is_named_with_the_option() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("settings");
        fs::create_dir(&dir).unwrap();
        while_not_writable(&dir, || {
            let error = make_ready(&dir).expect_err("a read-only folder was accepted");
            assert!(error.contains(&dir.display().to_string()), "{error}");
            assert!(error.contains("--config-dir"), "{error}");
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_it_makes_is_0700_and_one_already_there_is_left() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempdir().unwrap();
        let dir = temp.path().join("made");
        make_ready(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);

        let existing = temp.path().join("existing");
        fs::create_dir(&existing).unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o755)).unwrap();
        make_ready(&existing).unwrap();
        assert_eq!(fs::metadata(&existing).unwrap().permissions().mode() & 0o777, 0o755);
    }

    #[cfg(unix)]
    fn while_unreadable(path: &Path, check: impl FnOnce()) {
        use std::os::unix::fs::PermissionsExt;

        let original = fs::metadata(path).unwrap().permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::File::open(path).is_ok();
        if !readable {
            check();
        } else {
            eprintln!("not checked: this user can read a closed file");
        }
        fs::set_permissions(path, original).unwrap();
    }

    #[cfg(unix)]
    fn while_not_writable(dir: &Path, check: impl FnOnce()) {
        use std::os::unix::fs::PermissionsExt;

        let original = fs::metadata(dir).unwrap().permissions();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
        let writable = fs::write(dir.join("probe"), b"").is_ok();
        if writable {
            fs::remove_file(dir.join("probe")).unwrap();
        }
        if !writable {
            check();
        } else {
            eprintln!("not checked: this user can write to a closed folder");
        }
        fs::set_permissions(dir, original).unwrap();
    }

    #[cfg(windows)]
    fn while_unreadable(path: &Path, check: impl FnOnce()) {
        use std::os::windows::fs::OpenOptionsExt;

        let file = fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap();
        check();
        drop(file);
    }

    #[cfg(windows)]
    fn while_not_writable(dir: &Path, check: impl FnOnce()) {
        let set = |deny: bool| {
            let rule: &[&str] = if deny {
                &["/deny", "*S-1-1-0:(WD)"]
            } else {
                &["/remove:d", "*S-1-1-0"]
            };
            let done = std::process::Command::new("icacls").arg(dir).args(rule).output().unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        set(true);
        let probe = dir.join("probe");
        if fs::write(&probe, b"").is_ok() {
            fs::remove_file(&probe).unwrap();
            set(false);
            eprintln!("not checked: this user can write to a closed folder");
            return;
        }
        check();
        set(false);
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_it_makes_is_closed_to_others() {
        use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let sid = crate::rights::current_user_sid().unwrap();
        let sid = crate::rights::as_read_back(&sid);
        let sddl = |dir: &Path| -> String {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> =
                dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let mut dacl = std::ptr::null_mut();
            // SAFETY: all pointers are to live, writable values; `dir` is NUL-terminated.
            let code = unsafe {
                GetNamedSecurityInfoW(
                    wide.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut dacl,
                    std::ptr::null_mut(),
                    &mut descriptor,
                )
            };
            assert_eq!(code, 0);
            let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
            // SAFETY: `descriptor` is a valid security descriptor obtained above.
            let done = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor,
                    1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(done, 0);
            let mut length = 0;
            // SAFETY: the system returned a NUL-terminated string in `text`.
            unsafe {
                while *text.add(length) != 0 {
                    length += 1;
                }
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
                LocalFree(descriptor as HLOCAL);
                text
            }
        };

        let temp = tempdir().unwrap();
        let dir = temp.path().join("made");
        make_ready(&dir).unwrap();
        let text = sddl(&dir);
        assert!(text.starts_with("D:P"), "{text}");
        assert_eq!(text.matches("(A;").count(), 3, "{text}");
        assert!(text.contains("(A;OICI;FA;;;SY)"), "{text}");
        assert!(text.contains("(A;OICI;FA;;;BA)"), "{text}");
        assert!(text.contains(&format!("(A;OICI;FA;;;{sid})")), "{text}");

        let inside = dir.join("inside.txt");
        fs::write(&inside, "inside").unwrap();
        let inside_text = sddl(&inside);
        assert_eq!(inside_text.matches("(A;").count(), 3, "{inside_text}");
        assert!(inside_text.contains(";FA;;;SY)"), "{inside_text}");
        assert!(inside_text.contains(";FA;;;BA)"), "{inside_text}");
        assert!(inside_text.contains(&format!(";FA;;;{sid})")), "{inside_text}");

        let existing = temp.path().join("existing");
        fs::create_dir(&existing).unwrap();
        let before = sddl(&existing);
        make_ready(&existing).unwrap();
        assert_eq!(sddl(&existing), before);
    }

    #[test]
    fn config_dir_missing_or_twice_is_refused() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            with_config_dir(args(&["--config-dir"]).into_iter()),
            Err(CONFIG_DIR_MISSING)
        );
        assert_eq!(
            with_config_dir(args(&["--config-dir", "a", "--config-dir", "b"]).into_iter()),
            Err(CONFIG_DIR_TWICE)
        );
        let rest = with_config_dir(args(&["--other", "x", "--config-dir", "a"]).into_iter());
        assert_eq!(
            rest,
            Ok((
                Some(PathBuf::from("a")),
                vec![OsString::from("--other"), OsString::from("x")]
            ))
        );
    }

    #[test]
    fn a_relative_folder_is_made_absolute() {
        let relative = PathBuf::from("settings-folder-test");
        let absolute_path = absolute(relative);
        assert!(absolute_path.is_absolute(), "{}", absolute_path.display());
        assert_eq!(
            absolute_path,
            without_verbatim(std::env::current_dir().unwrap().join("settings-folder-test"))
        );
    }

    #[test]
    fn the_window_takes_the_option_then_the_variable_then_beside_the_program() {
        let temp = tempdir().unwrap();
        let program = temp.path().join("bin").join("llm_mesh");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        let option = temp.path().join("option");
        let variable = temp.path().join("variable");
        let per_user = temp.path().join("per-user");
        let folder = for_window(
            Some(option.clone()),
            Some(variable.clone().into()),
            &program,
            || per_user.clone(),
        )
        .unwrap();
        assert_eq!(folder.dir, option);
        assert_eq!(folder.option, Some(option));
        assert_eq!(folder.fallback, None);
        let folder =
            for_window(None, Some(variable.clone().into()), &program, || per_user.clone()).unwrap();
        assert_eq!(folder.dir, variable);
        assert_eq!(folder.option, None);
        assert_eq!(folder.fallback, None);
        let beside = without_verbatim(fs::canonicalize(program.parent().unwrap()).unwrap())
            .join("config");
        let folder = for_window(None, None, &program, || per_user.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.option, None);
        assert_eq!(folder.fallback, None);
    }

    #[test]
    fn a_beside_folder_that_cannot_be_used_falls_back_with_its_reason() {
        let temp = tempdir().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let program = bin.join("llm_mesh");
        fs::write(&program, "").unwrap();
        fs::write(bin.join("config"), "not a folder").unwrap();
        let fallback = temp.path().join("per-user");
        let folder = for_window(None, None, &program, || fallback.clone()).unwrap();
        assert_eq!(folder.dir, fallback);
        let reason = folder.fallback.expect("no reason for the fallback");
        assert!(reason.contains("Cannot use the settings folder"), "{reason}");
        assert!(reason.contains("it is not a folder"), "{reason}");
        assert!(reason.contains("config"), "{reason}");
        assert!(!fallback.exists(), "the per-user folder is left to the app as before");
    }

    #[test]
    fn a_chosen_folder_that_cannot_be_used_is_never_replaced() {
        let temp = tempdir().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let program = bin.join("llm_mesh");
        fs::write(&program, "").unwrap();
        let bad = temp.path().join("not-a-folder");
        fs::write(&bad, "x").unwrap();
        let mut fell_back = false;
        let fallback = temp.path().join("per-user");
        let error = for_window(Some(bad.clone()), None, &program, || {
            fell_back = true;
            fallback.clone()
        })
        .expect_err("a chosen folder that is a file was accepted");
        assert!(!fell_back);
        assert!(error.contains("it is not a folder"), "{error}");
        let error = for_window(None, Some(bad.into()), &program, || {
            fell_back = true;
            fallback.clone()
        })
        .expect_err("a chosen variable that is a file was accepted");
        assert!(!fell_back);
        assert!(error.contains("it is not a folder"), "{error}");
    }

    fn bytes_for(name: &str) -> Vec<u8> {
        if name == IDENTITY_FILE { b"identity key".to_vec() } else { valid(name) }
    }

    fn program_in(temp: &tempfile::TempDir, folder: &str) -> (PathBuf, PathBuf) {
        let bin = temp.path().join(folder).join("bin");
        fs::create_dir_all(&bin).unwrap();
        let program = bin.join("llm_mesh");
        fs::write(&program, "").unwrap();
        let beside = without_verbatim(fs::canonicalize(&bin).unwrap()).join("config");
        (program, beside)
    }

    #[test]
    fn the_old_settings_are_taken_over_byte_for_byte_and_left_as_they_were() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        let original: Vec<_> = settings_files().map(|name| (name, bytes_for(name))).collect();
        for (name, bytes) in &original {
            fs::write(old.join(name), bytes).unwrap();
        }
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        assert_eq!(folder.option, None);
        for (name, expected) in &original {
            assert_eq!(&fs::read(beside.join(name)).unwrap(), expected, "{name}");
            assert_eq!(&fs::read(old.join(name)).unwrap(), expected, "{name}");
        }
        let moved = fs::read_to_string(old.join(MOVED_FILE)).unwrap();
        assert!(moved.contains(&beside.display().to_string()), "{moved}");
        assert!(moved.to_lowercase().contains("delete"), "{moved}");
        assert!(moved.to_lowercase().contains("private"), "{moved}");
        assert!(moved.to_lowercase().contains("network"), "{moved}");
    }

    #[test]
    fn damaged_settings_are_taken_over_as_they_are() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for (name, bytes) in [
            ("config.json", b"{ not json".as_slice()),
            ("networks.json", b"\x00\xff damaged".as_slice()),
            (IDENTITY_FILE, b"not a key".as_slice()),
        ] {
            fs::write(old.join(name), bytes).unwrap();
        }
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        for (name, bytes) in [
            ("config.json", b"{ not json".as_slice()),
            ("networks.json", b"\x00\xff damaged".as_slice()),
            (IDENTITY_FILE, b"not a key".as_slice()),
        ] {
            assert_eq!(fs::read(beside.join(name)).unwrap(), bytes, "{name}");
            assert_eq!(fs::read(old.join(name)).unwrap(), bytes, "{name}");
        }
    }

    #[test]
    fn only_the_settings_are_taken_over() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        let others = [
            "config.json.bad",
            "identity.key.bad",
            "app.lock",
            "app.pid",
            "network.lock",
            "control.sock",
            "server.log",
            "notes.txt",
        ];
        for name in others {
            fs::write(old.join(name), b"not settings").unwrap();
        }
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        for name in ["config.json", IDENTITY_FILE] {
            assert_eq!(fs::read(beside.join(name)).unwrap(), bytes_for(name), "{name}");
        }
        for name in others {
            // The start makes a lock file of its own there.
            let there = fs::read(beside.join(name)).unwrap_or_default();
            assert_ne!(there, b"not settings", "{name} was taken over");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_taken_settings_are_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            let path = old.join(name);
            fs::write(&path, bytes_for(name)).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        for_window(None, None, &program, || old.clone()).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            let mode = fs::metadata(beside.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{name}");
        }
    }

    #[test]
    fn the_old_settings_are_not_taken_over_with_the_option_or_the_variable() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        let option = temp.path().join("option");
        let folder = for_window(Some(option.clone()), None, &program, || -> PathBuf {
            panic!("the per-user folder was asked for with --config-dir")
        })
        .unwrap();
        assert_eq!(folder.dir, option);
        assert_eq!(folder.fallback, None);
        assert!(!old.join(MOVED_FILE).exists());
        assert_eq!(fs::read(old.join(IDENTITY_FILE)).unwrap(), bytes_for(IDENTITY_FILE));
        assert!(!beside.exists());

        let variable = temp.path().join("variable");
        let folder = for_window(None, Some(variable.clone().into()), &program, || -> PathBuf {
            panic!("the per-user folder was asked for with LLM_MESH_CONFIG_DIR")
        })
        .unwrap();
        assert_eq!(folder.dir, variable);
        assert_eq!(folder.fallback, None);
        assert!(!old.join(MOVED_FILE).exists());
        assert_eq!(fs::read(old.join(IDENTITY_FILE)).unwrap(), bytes_for(IDENTITY_FILE));
        assert!(!beside.exists());
    }

    #[test]
    fn the_settings_are_not_taken_over_when_beside_has_any_of_them() {
        for name in settings_files() {
            let temp = tempdir().unwrap();
            let (program, beside) = program_in(&temp, "one");
            let old = temp.path().join("per-user");
            fs::create_dir(&old).unwrap();
            for other in settings_files() {
                fs::write(old.join(other), bytes_for(other)).unwrap();
            }
            fs::create_dir_all(&beside).unwrap();
            let mine = b"mine";
            fs::write(beside.join(name), mine).unwrap();
            let folder = for_window(None, None, &program, || old.clone()).unwrap();
            assert_eq!(folder.dir, beside, "{name}");
            assert_eq!(folder.fallback, None, "{name}");
            assert_eq!(fs::read(beside.join(name)).unwrap(), mine, "{name}");
            for other in settings_files() {
                if other != name {
                    assert!(!beside.join(other).exists(), "{name}: {other} was taken over");
                }
            }
            assert!(!old.join(MOVED_FILE).exists(), "{name}");
            assert!(!old.join("app.lock").exists(), "{name}: lock file was made");
        }
    }

    #[test]
    fn an_empty_folder_beside_counts_as_new() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        fs::create_dir_all(&beside).unwrap();
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        for name in ["config.json", IDENTITY_FILE] {
            assert_eq!(fs::read(beside.join(name)).unwrap(), bytes_for(name), "{name}");
        }
        assert!(!beside.join(KEEP_PRIVATE_FILE).exists(), "an existing folder got a note");
        assert!(old.join(MOVED_FILE).exists());
    }

    #[test]
    fn nothing_old_leaves_no_note_and_no_lock_file() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        assert!(!old.exists(), "the per-user folder was made");

        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "two");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        assert!(!old.join(MOVED_FILE).exists());
        assert!(!old.join("app.lock").exists());
        assert_eq!(fs::read_dir(&old).unwrap().count(), 0);
    }

    #[test]
    fn a_second_copy_after_moved_starts_anew() {
        let temp = tempdir().unwrap();
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        let (program, beside) = program_in(&temp, "one");
        for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(fs::read(beside.join(IDENTITY_FILE)).unwrap(), bytes_for(IDENTITY_FILE));
        assert!(old.join(MOVED_FILE).exists());
        fs::remove_file(old.join("app.lock")).ok();

        let (other_program, other_beside) = program_in(&temp, "two");
        let folder = for_window(None, None, &other_program, || old.clone()).unwrap();
        assert_eq!(folder.dir, other_beside);
        assert_eq!(folder.fallback, None);
        for name in ["config.json", IDENTITY_FILE] {
            assert!(!other_beside.join(name).exists(), "{name} was taken over twice");
        }
        assert!(!old.join("app.lock").exists(), "the old folder was locked again");
    }

    #[test]
    fn an_old_folder_locked_by_a_window_stays_the_one_in_use() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        fs::create_dir_all(&beside).unwrap();
        let held = match instance::start(&old, |_| false, Duration::ZERO) {
            Start::First(Some(instance)) => instance,
            _ => panic!("the old folder could not be locked by a window"),
        };
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, old);
        let reason = folder.fallback.expect("no reason for using the old folder");
        assert!(reason.contains(&old.display().to_string()), "{reason}");
        assert!(reason.contains("in use"), "{reason}");
        assert!(!has_settings(&beside), "something was written beside");
        assert!(!old.join(MOVED_FILE).exists());
        drop(held);
    }

    #[test]
    fn an_old_folder_locked_without_an_id_stays_the_one_in_use() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        fs::create_dir_all(&beside).unwrap();
        let _lock = FileLock::take(&old.join("app.lock")).unwrap();
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, old);
        assert!(folder.fallback.is_some());
        assert!(!has_settings(&beside), "something was written beside");
        assert!(!old.join(MOVED_FILE).exists());
    }

    #[test]
    fn an_old_folder_locked_by_a_server_starts_beside_it() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        let _server = instance::start_server(&old, Duration::ZERO).unwrap();
        let folder = for_window(None, None, &program, || old.clone()).unwrap();
        assert_eq!(folder.dir, beside);
        assert_eq!(folder.fallback, None);
        for name in ["config.json", IDENTITY_FILE] {
            assert!(!beside.join(name).exists(), "{name} was taken over");
            assert_eq!(fs::read(old.join(name)).unwrap(), bytes_for(name), "{name}");
        }
        assert!(!old.join(MOVED_FILE).exists());
    }

    #[test]
    fn of_two_starts_at_once_neither_runs_with_the_old_folder() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in settings_files() {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        // The second one starts at each moment at which the first one writes.
        let seconds = Cell::new(0);
        let writer = |path: &Path, bytes: &[u8]| -> io::Result<()> {
            let second = for_window(None, None, &program, || old.clone()).unwrap();
            assert_eq!((second.dir, second.fallback), (beside.clone(), None));
            assert!(FileLock::take(&beside.join("app.lock")).is_err(), "the second one waits");
            seconds.set(seconds.get() + 1);
            write_private_file(path, bytes)
        };
        let first = for_window_with(None, None, &program, || old.clone(), writer).unwrap();
        assert_eq!((first.dir, first.fallback), (beside.clone(), None));
        assert_eq!(seconds.get(), settings_files().count());
        for name in settings_files() {
            let (new, before) = (fs::read(beside.join(name)), fs::read(old.join(name)));
            assert_eq!(new.unwrap(), before.unwrap(), "{name}");
        }
        FileLock::take(&beside.join("app.lock")).ok().expect("free for whoever runs");
    }

    #[test]
    fn a_failure_in_the_middle_leaves_nothing_beside() {
        let temp = tempdir().unwrap();
        let (program, beside) = program_in(&temp, "one");
        let old = temp.path().join("per-user");
        fs::create_dir(&old).unwrap();
        for name in ["config.json", "networks.json", IDENTITY_FILE] {
            fs::write(old.join(name), bytes_for(name)).unwrap();
        }
        fs::create_dir_all(&beside).unwrap();
        let writes = Cell::new(0);
        let writer = |path: &Path, bytes: &[u8]| -> io::Result<()> {
            writes.set(writes.get() + 1);
            if writes.get() == 2 {
                return Err(io::Error::new(io::ErrorKind::Other, "the disk is full"));
            }
            write_private_file(path, bytes)
        };
        let folder = for_window_with(None, None, &program, || old.clone(), writer).unwrap();
        assert_eq!(folder.dir, old);
        let reason = folder.fallback.expect("no reason for using the old folder");
        assert!(reason.contains("could not be taken over"), "{reason}");
        assert!(reason.contains("the disk is full"), "{reason}");
        assert!(!has_settings(&beside), "something was left beside");
        assert!(!old.join(MOVED_FILE).exists());
        for name in ["config.json", "networks.json", IDENTITY_FILE] {
            assert_eq!(fs::read(old.join(name)).unwrap(), bytes_for(name), "{name}");
        }
        assert_eq!(writes.get(), 2);
    }

    #[test]
    fn keep_private_is_put_only_when_the_app_makes_the_folder_beside_the_program() {
        let temp = tempdir().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let program = bin.join("llm_mesh");
        fs::write(&program, "").unwrap();
        let per_user = temp.path().join("per-user");
        let folder = for_window(None, None, &program, || per_user.clone()).unwrap();
        let beside = folder.dir;
        let keep = beside.join(KEEP_PRIVATE_FILE);
        let text = fs::read_to_string(&keep).expect("no KEEP PRIVATE.txt");
        let lines: Vec<_> = text.lines().collect();
        assert!((2..=4).contains(&lines.len()), "{text}");
        assert!(text.to_lowercase().contains("private"), "{text}");
        assert!(text.to_lowercase().contains("share"), "{text}");

        // An existing folder is left as it is, with or without its note.
        fs::write(&keep, "mine\n").unwrap();
        for_window(None, None, &program, || per_user.clone()).unwrap();
        assert_eq!(fs::read_to_string(&keep).unwrap(), "mine\n");
        fs::remove_file(&keep).unwrap();
        for_window(None, None, &program, || per_user.clone()).unwrap();
        assert!(!keep.exists(), "an existing folder got a new note");

        // A folder named by the option is not beside the program.
        let chosen = temp.path().join("chosen");
        for_window(Some(chosen.clone()), None, &program, || per_user.clone()).unwrap();
        assert!(!chosen.join(KEEP_PRIVATE_FILE).exists());
    }
}
