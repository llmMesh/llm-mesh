//! Windows rights: this account's SID and security descriptors made from SDDL.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HLOCAL, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows_sys::Win32::Security::{
    ACL, GetSecurityDescriptorDacl, GetTokenInformation, LookupAccountNameW, PSECURITY_DESCRIPTOR,
    PSID, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER, TokenUser,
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
        sid_to_string(user.User.Sid)
    })();
    // SAFETY: `token` came from `OpenProcessToken`.
    unsafe { CloseHandle(token) };
    result
}

/// The SID of an account by its name, as SDDL writes it. A service's account exists once the
/// service does.
pub fn account_sid(name: &str) -> io::Result<String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sid_len = 0u32;
    let mut domain_len = 0u32;
    let mut use_kind: SID_NAME_USE = 0;
    // SAFETY: null buffers ask for the sizes.
    unsafe {
        LookupAccountNameW(
            ptr::null(),
            wide.as_ptr(),
            ptr::null_mut(),
            &mut sid_len,
            ptr::null_mut(),
            &mut domain_len,
            &mut use_kind,
        );
    }
    if sid_len == 0 {
        return Err(account_error(io::Error::last_os_error()));
    }
    let mut sid = vec![0u64; (sid_len as usize).div_ceil(std::mem::size_of::<u64>())];
    let mut domain_len = domain_len.max(1);
    let mut domain = vec![0u16; domain_len as usize];
    // SAFETY: the buffers are writable and at least the sizes that were asked for.
    if unsafe {
        LookupAccountNameW(
            ptr::null(),
            wide.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut use_kind,
        )
    } == 0
    {
        return Err(account_error(io::Error::last_os_error()));
    }
    sid_to_string(sid.as_mut_ptr().cast())
}

/// The text form of a SID, as SDDL writes it.
fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut text: windows_sys::core::PWSTR = ptr::null_mut();
    // SAFETY: `sid` is a valid SID; `text` is freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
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
}

fn account_error(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("cannot read this account: {error}"))
}

/// `sid` as Windows writes it when it reads rights back: some accounts get two letters, such as `LA` for the
/// computer's own Administrator.
#[cfg(test)]
pub fn as_read_back(sid: &str) -> String {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

    let made = Descriptor::from_sddl(&format!("D:(A;;FA;;;{sid})")).unwrap();
    let mut text: windows_sys::core::PWSTR = ptr::null_mut();
    // SAFETY: the descriptor is valid; the text is freed below.
    let done = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            made.raw(),
            1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            ptr::null_mut(),
        )
    };
    assert_ne!(done, 0);
    let mut length = 0usize;
    // SAFETY: the system returned a NUL-terminated string in `text`.
    let sddl = unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text as HLOCAL);
        sddl
    };
    let account = sddl.strip_prefix("D:(A;;FA;;;").and_then(|rest| rest.strip_suffix(')'));
    account.unwrap_or_else(|| panic!("{sddl}")).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn some_accounts_are_read_back_as_two_letters() {
        assert_eq!(as_read_back("S-1-5-18"), "SY");
        assert_eq!(as_read_back("S-1-5-21-1-2-3-1001"), "S-1-5-21-1-2-3-1001");
    }

    #[test]
    fn an_accounts_sid_is_read_by_its_name() {
        assert_eq!(account_sid("NT AUTHORITY\\SYSTEM").unwrap(), "S-1-5-18");
    }
}
