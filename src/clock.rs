//! The time of day on this machine, in its time zone.

use crate::core::state::TimeOfDay;

/// The time of day on this machine, in its time zone.
#[cfg(windows)]
pub fn local_time() -> TimeOfDay {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

    let mut now = SYSTEMTIME::default();
    // SAFETY: the pointer is to a `SYSTEMTIME` that can be written. The call cannot fail.
    unsafe { GetLocalTime(&mut now) };
    TimeOfDay { hour: now.wHour as u8, minute: now.wMinute as u8, second: now.wSecond as u8 }
}

/// The time of day on this machine, in its time zone.
#[cfg(target_os = "linux")]
pub fn local_time() -> TimeOfDay {
    // SAFETY: `time` accepts null and then only returns the time.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    // SAFETY: `tm` is plain data, for which all zeros is a valid value.
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live values of the types the call expects.
    unsafe { libc::localtime_r(&now, &mut local) };
    TimeOfDay { hour: local.tm_hour as u8, minute: local.tm_min as u8, second: local.tm_sec as u8 }
}
