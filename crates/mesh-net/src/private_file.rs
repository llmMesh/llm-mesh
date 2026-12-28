//! Writes files that hold what is nobody else's business. They are never left half written.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Writes a file that, on Unix, only its owner can read, in the place of the one that is there. On
/// Windows the user's profile folder protects it.
///
/// It is written as `<name>.tmp` first and then renamed, so that `path` never has half a file. If this
/// fails, what was there is still there.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = write_beside(path, bytes)?;
    let placed = fs::rename(&temporary, path);
    if placed.is_err() {
        // The error that matters is the one above.
        let _ = fs::remove_file(&temporary);
    }
    placed
}

/// Writes what is to take the place of `path`, and returns where it is until then.
pub(crate) fn write_beside(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let temporary = temporary(path);
    // Left by a write that was interrupted. Its access mode may not be the one wanted here.
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    match write_new(&temporary, bytes) {
        Ok(()) => Ok(temporary),
        Err(NotWritten::Exists) => Err(ErrorKind::AlreadyExists.into()),
        Err(NotWritten::Failed(error)) => Err(error),
    }
}

/// Where the new content of `path` is until it is whole.
pub(crate) fn temporary(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(".tmp");
    name.into()
}

/// Why there is no new file.
pub(crate) enum NotWritten {
    /// There is one of that name, which was left alone.
    Exists,
    /// Nothing of it was left behind.
    Failed(io::Error),
}

/// Writes a new file that, on Unix, only its owner can ever read.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), NotWritten> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => NotWritten::Exists,
        _ => NotWritten::Failed(error),
    })?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    written.map_err(|error| {
        // It is this call's own. The error that matters is the one above.
        let _ = fs::remove_file(path);
        NotWritten::Failed(error)
    })
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn it_takes_the_place_of_the_old_one_or_leaves_it() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.json");
        fs::write(&path, "old").unwrap();
        // Left by a write that was interrupted.
        fs::write(temporary(&path), "half of so").unwrap();
        write_private_file(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!temporary(&path).exists());

        // Something in the way of the temporary file, and then of the file itself.
        fs::create_dir(temporary(&path)).unwrap();
        write_private_file(&path, b"newer").unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        fs::remove_dir(temporary(&path)).unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        write_private_file(&path, b"newer").unwrap_err();
        assert!(path.is_dir() && !temporary(&path).exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.json");
        for file in [&path, &temporary(&path)] {
            fs::write(file, "old").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        write_private_file(&path, b"new").unwrap();
        assert_eq!(mode(&path), 0o600);
        // From its creation on, before there is anything in it.
        assert_eq!(mode(&write_beside(&path, b"").unwrap()), 0o600);
    }
}
