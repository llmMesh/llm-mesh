//! A lock on a file, for one copy of this app at a time. It ends with the program, however that
//! ends; the file stays.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

/// The file is this one's alone while this is there.
pub struct FileLock(File);

impl FileLock {
    /// Creates the file and its folder if they are missing. Does not wait: `WouldBlock` if another
    /// has it locked.
    pub fn take(path: &Path) -> Result<Self, TryLockError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(TryLockError::Error)?;
        }
        let mut options = OpenOptions::new();
        let file = options.write(true).create(true).truncate(false).open(path);
        let file = file.map_err(TryLockError::Error)?;
        file.try_lock()?;
        Ok(Self(file))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Closing the file would do it too, but Windows may take its time then.
        self.0.unlock().ok();
    }
}
