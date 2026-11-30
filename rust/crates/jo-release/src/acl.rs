//! Owner-only files through the Windows security API (no icacls/PowerShell).

use std::fs::File;
use std::io::{self, Write};
use std::os::windows::io::FromRawHandle;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

/// Frees a `LocalAlloc`ed pointer returned by the security API.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Windows API that documents LocalFree.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

/// The current user's SID as `S-1-5-...`.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: standard token query; buffers are sized by the first call and
    // aligned for TOKEN_USER (u64 storage); every handle/allocation is released.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let result = (|| -> io::Result<String> {
            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
            GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), needed, &mut needed)?;
            let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let _owned = Local(text.0.cast());
            text.to_string().map_err(io::Error::other)
        })();
        let _ = CloseHandle(token);
        result
    }
}

/// The DACL every private key file gets: protected (no inheritance), full
/// control for the current user only.
pub fn owner_only_sddl() -> io::Result<String> {
    Ok(format!("D:P(A;;FA;;;{})", current_user_sid()?))
}

/// Create `path` (never overwriting) with an owner-only DACL applied at
/// creation, so the content is never readable by anyone else, and write
/// `data` to it.
pub fn create_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let sddl = HSTRING::from(owner_only_sddl()?);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid SDDL string; the descriptor is freed by `Local`.
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut descriptor, None)? };
    let _owned = Local(descriptor.0);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: valid path, attributes and descriptor for the duration of the call.
    let handle = unsafe {
        CreateFileW(
            &HSTRING::from(path),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            Some(&attributes),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )?
    };
    // SAFETY: a fresh, owned file handle; File closes it.
    let mut file = unsafe { File::from_raw_handle(handle.0) };
    file.write_all(data)?;
    file.sync_all()
}

/// A file's DACL in SDDL form (for verification and tests).
pub fn dacl(path: &Path) -> io::Result<String> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid path; the descriptor is freed by `Local`.
    let status = unsafe {
        GetNamedSecurityInfoW(
            &HSTRING::from(path),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut descriptor,
        )
    };
    status.ok()?;
    let _owned = Local(descriptor.0);
    let mut text = PWSTR::null();
    // SAFETY: valid descriptor; the string is freed by `Local`.
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )?
    };
    let _string = Local(text.0.cast());
    // SAFETY: a NUL-terminated string from Windows.
    unsafe { text.to_string() }.map_err(io::Error::other)
}

/// `sddl` as Windows prints it back, so it compares equal to [`dacl`]'s
/// output (Windows writes well-known accounts as aliases, e.g. `LA` for the
/// built-in Administrator).
pub fn canonical_sddl(sddl: &str) -> io::Result<String> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid SDDL string; the descriptor is freed by `Local`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(sddl),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?
    };
    let _owned = Local(descriptor.0);
    let mut text = PWSTR::null();
    // SAFETY: valid descriptor; the string is freed by `Local`.
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )?
    };
    let _string = Local(text.0.cast());
    // SAFETY: a NUL-terminated string from Windows.
    unsafe { text.to_string() }.map_err(io::Error::other)
}
