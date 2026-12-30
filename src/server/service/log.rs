//! The service's log: standard error becomes a pipe, and a thread writes its lines to server.log.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle};
use windows_sys::Win32::System::Pipes::CreatePipe;

/// When `server.log` is moved to `server.log.1`.
pub(super) const LIMIT: u64 = 5 * 1024 * 1024;

pub(super) const LOG_FILE: &str = "server.log";
const LOG_OLD: &str = "server.log.1";
const READ_CHUNK: usize = 4096;
/// A line without an end is written out at this length.
const MAX_LINE: usize = 64 * 1024;
/// How long the end of the service waits for the log thread to finish.
const FINISH_WAIT: Duration = Duration::from_secs(5);

/// Standard error, now a pipe, and the thread that reads it.
pub(super) struct Capture {
    original: HANDLE,
    writer: Option<OwnedHandle>,
    done: mpsc::Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Sends standard error to a pipe whose lines are written to `server.log` in `dir`. Returns
    /// `None` if the pipe cannot be made; the server then runs without a log.
    pub(super) fn start(dir: &Path, limit: u64) -> Option<Self> {
        let mut read: HANDLE = std::ptr::null_mut();
        let mut write: HANDLE = std::ptr::null_mut();
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 0,
        };
        // SAFETY: `read` and `write` are writable; `attributes` is valid for the call.
        if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
            return None;
        }
        // SAFETY: the handle is the one this process writes standard error to.
        let original = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
        // SAFETY: `write` came from `CreatePipe`.
        if unsafe { SetStdHandle(STD_ERROR_HANDLE, write) } == 0 {
            // SAFETY: both handles came from `CreatePipe`.
            unsafe {
                CloseHandle(read);
                CloseHandle(write);
            }
            return None;
        }
        // SAFETY: `read` came from `CreatePipe` and is owned by the thread's file.
        let reader = unsafe { File::from_raw_handle(read as RawHandle) };
        // SAFETY: `write` came from `CreatePipe` and is closed by `OwnedHandle`.
        let writer = unsafe { OwnedHandle::from_raw_handle(write as RawHandle) };
        let dir = dir.to_path_buf();
        let (done_tx, done) = mpsc::channel();
        let spawned = thread::Builder::new().name("service-log".into()).spawn(move || {
            read_lines(reader, &dir, limit, &mut Stamp::now);
            let _ = done_tx.send(());
        });
        match spawned {
            Ok(handle) => Some(Self {
                original,
                writer: Some(writer),
                done,
                thread: Some(handle),
            }),
            Err(_) => {
                // SAFETY: this restores the handle that was there before.
                unsafe { SetStdHandle(STD_ERROR_HANDLE, original) };
                drop(writer);
                None
            }
        }
    }

    /// Restores standard error, closes the pipe and waits a little for the last lines to be
    /// written. It never waits without an end: a child that held the pipe cannot keep it here.
    pub(super) fn finish(mut self) {
        // SAFETY: this restores the handle that was there before.
        unsafe { SetStdHandle(STD_ERROR_HANDLE, self.original) };
        drop(self.writer.take());
        match self.done.recv_timeout(FINISH_WAIT) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(handle) = self.thread.take() {
                    let _ = handle.join();
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                self.thread.take();
            }
        }
    }
}

/// A local date and time, as the log writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

impl Stamp {
    fn now() -> Self {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;

        let mut now = windows_sys::Win32::Foundation::SYSTEMTIME::default();
        // SAFETY: the pointer is to a `SYSTEMTIME` that can be written.
        unsafe { GetLocalTime(&mut now) };
        Self {
            year: now.wYear,
            month: now.wMonth,
            day: now.wDay,
            hour: now.wHour,
            minute: now.wMinute,
            second: now.wSecond,
        }
    }

    /// The prefix, then the line, with a newline; bytes that are not UTF-8 are shown with the
    /// replacement character.
    pub(super) fn format(&self, line: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} ",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
        .into_bytes();
        out.extend_from_slice(String::from_utf8_lossy(line).as_bytes());
        out.push(b'\n');
        out
    }
}

/// Writes `pending` as one line.
fn write_pending(writer: &mut Writer, pending: &mut Vec<u8>, now: &mut impl FnMut() -> Stamp) {
    if pending.last() == Some(&b'\r') {
        pending.pop();
    }
    writer.write_line(&now(), pending);
    pending.clear();
}

/// Reads lines from a pipe and writes them with a date and time to `server.log`, moving it to
/// `server.log.1` at `limit`. A line without an end is written out at 64 KB. A file that cannot
/// be written is skipped; the reader always reads on, so the server cannot hang on its standard
/// error.
fn read_lines(mut reader: impl Read, dir: &Path, limit: u64, mut now: impl FnMut() -> Stamp) {
    let mut writer = Writer::new(dir.to_path_buf(), limit);
    let mut pending = Vec::new();
    let mut piece_open = false;
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for &byte in &chunk[..count] {
            if byte == b'\n' {
                if !(piece_open && (pending.is_empty() || pending.as_slice() == b"\r")) {
                    write_pending(&mut writer, &mut pending, &mut now);
                }
                pending.clear();
                piece_open = false;
            } else {
                pending.push(byte);
                if pending.len() >= MAX_LINE {
                    write_pending(&mut writer, &mut pending, &mut now);
                    piece_open = true;
                }
            }
        }
    }
    if !pending.is_empty() {
        write_pending(&mut writer, &mut pending, &mut now);
    }
}

struct Writer {
    dir: PathBuf,
    limit: u64,
    file: Option<File>,
    size: u64,
}

impl Writer {
    fn new(dir: PathBuf, limit: u64) -> Self {
        Self { dir, limit, file: None, size: 0 }
    }

    fn write_line(&mut self, stamp: &Stamp, line: &[u8]) {
        let bytes = stamp.format(line);
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if self.limit > 0 && self.size > 0 && self.size.saturating_add(size) > self.limit {
            self.rotate();
        }
        if self.append(&bytes).is_err() {
            self.file = None;
            return;
        }
        self.size = self.size.saturating_add(size);
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            let path = self.dir.join(LOG_FILE);
            let file = OpenOptions::new().create(true).append(true).open(&path)?;
            self.size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
            self.file = Some(file);
        }
        let file = self.file.as_mut().expect("the file was just opened");
        file.write_all(bytes)?;
        file.flush()
    }

    fn rotate(&mut self) {
        self.file = None;
        let path = self.dir.join(LOG_FILE);
        let old = self.dir.join(LOG_OLD);
        let _ = fs::rename(path, old);
        self.size = 0;
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use tempfile::tempdir;

    use super::*;

    const STAMP: Stamp = Stamp {
        year: 2026,
        month: 12,
        day: 30,
        hour: 11,
        minute: 22,
        second: 33,
    };

    struct Pieces {
        parts: Vec<Vec<u8>>,
        read: usize,
    }

    impl Read for Pieces {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.parts.is_empty() {
                return Ok(0);
            }
            let part = &self.parts[0];
            let count = part.len().min(buffer.len());
            buffer[..count].copy_from_slice(&part[..count]);
            self.read += count;
            if count == self.parts[0].len() {
                self.parts.remove(0);
            } else {
                self.parts[0].drain(..count);
            }
            Ok(count)
        }
    }

    #[test]
    fn a_line_gets_the_date_and_time_and_bad_bytes_are_not_lost() {
        assert_eq!(
            STAMP.format(b"hello"),
            b"2026-12-30 11:22:33 hello\n".to_vec()
        );
        let formatted = STAMP.format(&[b'a', 0xff, b'b']);
        assert_eq!(
            String::from_utf8_lossy(&formatted),
            "2026-12-30 11:22:33 a\u{fffd}b\n"
        );
    }

    #[test]
    fn pieces_a_line_without_an_end_and_rotation_are_written() {
        let temp = tempdir().unwrap();
        let limit = 75;
        let mut reader = Pieces {
            parts: vec![
                b"first ".to_vec(),
                b"line\nsecond line\n".to_vec(),
                vec![b'b', b'a', b'd', 0xff, b'\n'],
                b"without an end".to_vec(),
            ],
            read: 0,
        };
        read_lines(&mut reader, temp.path(), limit, || STAMP);
        let first = fs::read_to_string(temp.path().join(LOG_OLD)).unwrap();
        let second = fs::read_to_string(temp.path().join(LOG_FILE)).unwrap();
        let all = format!("{first}{second}");
        let lines: Vec<&str> = all.lines().collect();
        assert_eq!(lines.len(), 4, "{all:?}");
        assert!(lines.iter().all(|line| line.starts_with("2026-12-30 11:22:33 ")), "{all:?}");
        let joined = lines.join("\n");
        assert!(joined.contains("first line"), "{joined}");
        assert!(joined.contains("second line"), "{joined}");
        assert!(joined.contains("bad\u{fffd}"), "{joined}");
        assert!(joined.contains("without an end"), "{joined}");
        assert!(fs::metadata(temp.path().join(LOG_FILE)).unwrap().len() <= limit + 40);
    }

    #[test]
    fn a_line_without_an_end_is_written_out_at_64_kb() {
        let temp = tempdir().unwrap();
        let mut data = vec![b'x'; MAX_LINE + 10];
        data.extend_from_slice(b"\nlast\n");
        let mut reader = Pieces { parts: vec![data], read: 0 };
        read_lines(&mut reader, temp.path(), 0, || STAMP);
        let log = fs::read_to_string(temp.path().join(LOG_FILE)).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].len(), 20 + MAX_LINE);
        assert_eq!(lines[1], "2026-12-30 11:22:33 xxxxxxxxxx");
        assert_eq!(lines[2], "2026-12-30 11:22:33 last");
        assert!(reader.parts.is_empty());
    }

    #[test]
    fn a_log_that_cannot_be_written_is_skipped_and_the_pipe_is_still_read() {
        let temp = tempdir().unwrap();
        fs::create_dir(temp.path().join(LOG_FILE)).unwrap();
        let data = vec![b'x'; 20 * 1024];
        let mut reader = Pieces { parts: vec![data], read: 0 };
        read_lines(&mut reader, temp.path(), 75, || STAMP);
        assert!(reader.parts.is_empty());
        assert_eq!(reader.read, 20 * 1024);
    }

    const HELPER_ENV: &str = "LLM_MESH_SERVICE_LOG_HELPER";

    #[test]
    fn log_pipe_helper() {
        let Some(dir) = std::env::var_os(HELPER_ENV) else { return };
        let capture = Capture::start(Path::new(&dir), LIMIT).expect("the pipe is made");
        eprintln!("through the pipe");
        let _ = std::panic::catch_unwind(|| panic!("a panic message in the log test"));
        capture.finish();
    }

    #[test]
    fn standard_error_becomes_a_pipe_and_a_panic_reaches_the_log() {
        let temp = tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "server::service::log::tests::log_pipe_helper", "--nocapture"])
            .env(HELPER_ENV, temp.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = fs::read_to_string(temp.path().join(LOG_FILE)).unwrap();
        assert!(text.contains("through the pipe"), "{text}");
        assert!(text.contains("a panic message in the log test"), "{text}");
        assert!(
            text.lines().all(|line| {
                line.len() >= 20
                    && line.as_bytes()[4] == b'-'
                    && line.as_bytes()[7] == b'-'
                    && line.as_bytes()[10] == b' '
                    && line.as_bytes()[13] == b':'
            }),
            "{text}"
        );
    }
}
