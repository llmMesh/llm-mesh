//! Windows rights: this account's SID and security descriptors made from SDDL.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HLOCAL, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows_sys::Win32::Security::{
    ACL, GetSecurityDescriptorDacl, GetTokenInformation, PSECURITY_DESCRIPTOR, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// A security descriptor made from SDDL text; freed when dropped.
pub struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    pub fn from_sddl(sddl: &str) -> io::Result<Self> {
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut raw: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated, and `raw` is freed by `Descriptor`.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                1,
                &mut raw,
                ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(raw))
    }

    /// The descriptor's DACL, which is alive while this descriptor is.
    pub fn dacl(&self) -> io::Result<*mut ACL> {
        let mut present = 0;
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut defaulted = 0;
        // SAFETY: the descriptor is valid.
        let got = unsafe {
            GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted)
        };
        if got == 0 || present == 0 || dacl.is_null() {
            return Err(io::Error::other("cannot read the rights that were made"));
        }
        Ok(dacl)
    }

    pub fn raw(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the descriptor came from ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.0 as HLOCAL) };
    }
}

/// The SID of the account that runs this copy, as SDDL writes it.
pub fn current_user_sid() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `token` is a live writable value; the process handle is the pseudo handle of this one.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(account_error(io::Error::last_os_error()));
    }
    let result = (|| {
        let mut needed = 0u32;
        // SAFETY: a null buffer with length 0 asks for the size.
        unsafe {
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::other("cannot read this account"));
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
        // SAFETY: `buffer` is aligned for `TOKEN_USER`, writable, and at least `needed` bytes long.
        if unsafe {
            GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), needed, &mut needed)
        } == 0
        {
            return Err(account_error(io::Error::last_os_error()));
        }
        // SAFETY: `GetTokenInformation` filled the buffer with a `TOKEN_USER` at its start.
        let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        let mut text: windows_sys::core::PWSTR = ptr::null_mut();
        // SAFETY: `user.User.Sid` is a valid SID in the buffer; `text` is freed below.
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
            return Err(account_error(io::Error::last_os_error()));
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

fn account_error(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("cannot read this account: {error}"))
}
