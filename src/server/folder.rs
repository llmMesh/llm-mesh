//! The server's settings folder: where it is, and whether it can be used.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::app_name;
use crate::config::Config;
use crate::core::SavedKey;
use crate::engines::Keys;
use crate::network::file::NetworksFile;
use crate::network::friends::FriendsFile;
use crate::network::names_file::NamesFile;
use crate::private_file::Contents;

/// The settings files that must be readable and sound before the server starts.
const SETTINGS_FILES: [&str; 6] = [
    "config.json",
    "networks.json",
    "engine-keys.json",
    "lan-key.json",
    "friends.json",
    "friend-names.json",
];

/// The option, else `LLM_MESH_CONFIG_DIR`, else `config` beside the program's real place.
pub fn of(asked: Option<PathBuf>, program: &Path) -> PathBuf {
    let variable = std::env::var_os(app_name::CONFIG_DIR_ENV);
    of_with(asked, variable, program)
}

fn of_with(asked: Option<PathBuf>, variable: Option<OsString>, program: &Path) -> PathBuf {
    if let Some(dir) = asked {
        return dir;
    }
    if let Some(dir) = variable.filter(|dir| !dir.is_empty()) {
        return dir.into();
    }
    let program = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let program = without_verbatim(program);
    let parent = program.parent().unwrap_or_else(|| Path::new(""));
    parent.join("config")
}

/// Without the `\\?\` that Windows puts before a canonical path.
fn without_verbatim(path: PathBuf) -> PathBuf {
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

/// Makes the folder private when it makes it, checks that it can be written to, and checks each
/// settings file that is there.
pub fn make_ready(dir: &Path) -> Result<(), String> {
    make_ready_with(dir, make_private)
}

fn make_ready_with(
    dir: &Path,
    close: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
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
    let sid = current_user_sid().map_err(|why| cannot_use(dir, why))?;
    let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})");
    set_dacl(dir, &sddl).map_err(|why| cannot_use(dir, why))
}

#[cfg(windows)]
fn set_dacl(dir: &Path, sddl: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SE_FILE_OBJECT,
        SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };

    let sddl = wide(std::ffi::OsStr::new(sddl));
    let dir = wide(dir.as_os_str());
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the strings are NUL-terminated, and `descriptor` is freed below.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 {
        return Err(format!("cannot make the rights: {}", std::io::Error::last_os_error()));
    }
    let result = (|| {
        let mut present = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = 0;
        // SAFETY: `descriptor` is a valid security descriptor obtained above.
        let got = unsafe {
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
        };
        if got == 0 || present == 0 || dacl.is_null() {
            return Err("cannot read the rights that were made".to_owned());
        }
        // SAFETY: the ACL belongs to `descriptor`, which is alive until below.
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
            return Err(format!("cannot set the rights: {}", std::io::Error::from_raw_os_error(code as i32)));
        }
        Ok(())
    })();
    // SAFETY: `descriptor` came from `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
    unsafe { LocalFree(descriptor as HLOCAL) };
    result
}

#[cfg(windows)]
fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// The SID of the account that runs this copy, as SDDL writes it.
#[cfg(windows)]
fn current_user_sid() -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a live writable value; the process handle is the pseudo handle of this one.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(format!("cannot read this account: {}", std::io::Error::last_os_error()));
    }
    let result = (|| {
        let mut needed = 0u32;
        // SAFETY: a null buffer with length 0 asks for the size.
        unsafe {
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err("cannot read this account".to_owned());
        }
        let mut buffer =
            vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
        // SAFETY: `buffer` is aligned for `TOKEN_USER`, writable, and at least `needed` bytes long.
        if unsafe {
            GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), needed, &mut needed)
        } == 0
        {
            return Err(format!("cannot read this account: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: `GetTokenInformation` filled the buffer with a `TOKEN_USER` at its start.
        let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: `user.User.Sid` is a valid SID in the buffer; `text` is freed below.
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
            return Err(format!("cannot read this account: {}", std::io::Error::last_os_error()));
        }
        let mut length = 0usize;
        // SAFETY: the system returned a NUL-terminated string in `text`.
        let sid = unsafe {
            while *text.add(length) != 0 {
                length += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text as HLOCAL);
            sid
        };
        Ok(sid)
    })();
    // SAFETY: `token` came from `OpenProcessToken`.
    unsafe { CloseHandle(token) };
    result
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;

    use tempfile::tempdir;

    use super::*;
    use crate::config::Config;
    use crate::engines::Keys;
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
        let beside = program.parent().unwrap().join("config");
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
        let error = make_ready_with(&dir, |_| Err("it cannot be closed".into()))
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

        let sid = current_user_sid().unwrap();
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
}
