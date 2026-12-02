//! Where the process was when Windows stopped it: an access violation or
//! another exception that no panic hook sees. Records the exception code, the
//! address it touched and the call stack as module + offset (module names
//! only, never paths), with the local time. No memory contents, so nothing
//! from Jira can end up in it.
//!
//! The record is written without touching the heap, which may be what broke,
//! and Windows then carries on as it would have (error reporting, exit code).

use std::fmt;
use std::path::Path;
use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, HMODULE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, GetFileSizeEx, OPEN_ALWAYS, WriteFile,
};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, EXCEPTION_RECORD, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::core::PCWSTR;

/// GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | ..._UNCHANGED_REFCOUNT.
const MODULE_FROM_ADDRESS: u32 = 0x4 | 0x2;
/// EXCEPTION_CONTINUE_SEARCH: let Windows go on as it would have.
const CONTINUE_SEARCH: i32 = 0;
/// No more records once the log is this big.
const MAX_LOG: i64 = 1 << 20;
const FRAMES: usize = 48;

static LOG: OnceLock<Vec<u16>> = OnceLock::new();

/// Record unhandled exceptions in `log` (appended). Once per process.
pub fn install(log: &Path) {
    use std::os::windows::ffi::OsStrExt as _;
    let wide: Vec<u16> = log.as_os_str().encode_wide().chain([0]).collect();
    if LOG.set(wide).is_ok() {
        // SAFETY: `filter` is a plain function that lives for the whole process.
        unsafe {
            SetUnhandledExceptionFilter(Some(filter));
        }
    }
}

unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if let Some(log) = LOG.get() {
        // SAFETY: Windows hands the filter valid exception pointers (or null).
        let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
        let mut frames = [std::ptr::null_mut(); FRAMES];
        // SAFETY: writes at most `frames.len()` entries.
        let n = unsafe { RtlCaptureStackBackTrace(0, &mut frames, None) } as usize;
        let mut text = Text::new();
        describe(&mut text, record, frames[..n].iter().map(|f| *f as usize), now(), unsafe { GetCurrentThreadId() });
        append(log, text.as_bytes());
    }
    CONTINUE_SEARCH
}

/// The local time, "YYYY-MM-DD HH:MM:SS".
fn now() -> [u16; 6] {
    // SAFETY: no arguments; returns a plain struct.
    let t = unsafe { GetLocalTime() };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond]
}

/// The whole record, as the fault log's other entries: a time line, then the details.
fn describe(
    out: &mut impl fmt::Write,
    record: Option<&EXCEPTION_RECORD>,
    frames: impl Iterator<Item = usize>,
    [y, mo, d, h, mi, s]: [u16; 6],
    thread: u32,
) {
    let _ = writeln!(out, "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}");
    match record {
        Some(r) => {
            let _ = write!(out, "exception {:#010x} at ", r.ExceptionCode.0 as u32);
            place(out, r.ExceptionAddress as usize);
            let _ = writeln!(out, " (thread {thread})");
            // An access violation says what it tried and where.
            if r.ExceptionCode.0 as u32 == 0xC000_0005 && r.NumberParameters >= 2 {
                let what = match r.ExceptionInformation[0] {
                    0 => "reading",
                    1 => "writing",
                    8 => "running",
                    _ => "using",
                };
                let _ = writeln!(out, "{what} address {:#x}", r.ExceptionInformation[1]);
            }
        }
        None => {
            let _ = writeln!(out, "exception with no record (thread {thread})");
        }
    }
    let _ = writeln!(out, "stack:");
    for frame in frames {
        let _ = write!(out, "  ");
        place(out, frame);
        let _ = writeln!(out);
    }
}

/// `module+0xoffset`, or the bare address outside any module.
fn place(out: &mut impl fmt::Write, address: usize) {
    let mut module = HMODULE::default();
    // SAFETY: with FROM_ADDRESS the "name" is only an address to look up.
    let found = unsafe { GetModuleHandleExW(MODULE_FROM_ADDRESS, PCWSTR(address as *const u16), &mut module) };
    if found.is_err() {
        let _ = write!(out, "{address:#x}");
        return;
    }
    let mut path = [0u16; 512];
    // SAFETY: writes at most `path.len()` characters.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
    let path = &path[..len.min(path.len())];
    let name = path.rsplit(|&c| c == u16::from(b'\\') || c == u16::from(b'/')).next().unwrap_or(path);
    for &c in name {
        // Printable ASCII as it is; anything else would need converting.
        let _ = out.write_char(if (0x20..0x7f).contains(&c) { char::from(c as u8) } else { '?' });
    }
    let _ = write!(out, "+{:#x}", address.wrapping_sub(module.0 as usize));
}

/// Append to the log, unless it can't be opened or is already full.
fn append(log: &[u16], bytes: &[u8]) {
    // SAFETY: `log` ends in a NUL; the handle is closed before returning.
    unsafe {
        let Ok(file) = CreateFileW(
            PCWSTR(log.as_ptr()),
            FILE_APPEND_DATA.0,
            FILE_SHARE_READ,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return;
        };
        let mut size = 0i64;
        if GetFileSizeEx(file, &mut size).is_ok() && size < MAX_LOG {
            let _ = WriteFile(file, Some(bytes), None, None);
        }
        let _ = CloseHandle(file);
    }
}

/// A fixed buffer for the record: anything past its end is dropped.
struct Text {
    bytes: [u8; 4096],
    len: usize,
}

impl Text {
    fn new() -> Self {
        Text { bytes: [0; 4096], len: 0 }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let take = s.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;
    use windows::Win32::Foundation::NTSTATUS;

    fn here() -> usize {
        here as fn() -> usize as usize
    }

    fn record(code: u32, info: [usize; 2]) -> EXCEPTION_RECORD {
        let mut r = EXCEPTION_RECORD {
            ExceptionCode: NTSTATUS(code as i32),
            ExceptionAddress: here() as *mut _,
            NumberParameters: 2,
            ..Default::default()
        };
        r.ExceptionInformation[..2].copy_from_slice(&info);
        r
    }

    #[test]
    fn an_access_violation_says_where_and_what_it_touched() {
        let mut out = String::new();
        let r = record(0xC000_0005, [1, 0x10]);
        describe(&mut out, Some(&r), [here(), 0x10].into_iter(), [2026, 12, 2, 9, 5, 7], 42);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "2026-12-02 09:05:07");
        assert!(lines[1].starts_with("exception 0xc0000005 at "), "{out}");
        assert!(lines[1].contains(".exe+0x") && lines[1].ends_with(" (thread 42)"), "{out}");
        assert_eq!(lines[2], "writing address 0x10");
        assert_eq!(lines[3], "stack:");
        assert!(lines[4].starts_with("  ") && lines[4].contains(".exe+0x"), "{out}");
        assert_eq!(lines[5], "  0x10", "an address outside every module stays bare");
    }

    #[test]
    fn module_names_never_carry_their_folders() {
        let mut out = String::new();
        place(&mut out, here());
        let name = out.split('+').next().unwrap();
        assert!(name.ends_with(".exe") && !name.contains('\\') && !name.contains('/'), "{out}");
        let offset = usize::from_str_radix(out.split("+0x").nth(1).unwrap(), 16).unwrap();
        assert!(offset > 0 && offset < here(), "an offset into the module, not the address: {out}");
    }

    #[test]
    fn other_exceptions_and_missing_records_still_leave_a_record() {
        let mut out = String::new();
        describe(&mut out, Some(&record(0xC000_001D, [0, 0])), std::iter::empty(), [2026, 1, 1, 0, 0, 0], 1);
        assert!(out.contains("exception 0xc000001d at ") && !out.contains("address 0x"), "{out}");
        let mut out = String::new();
        describe(&mut out, None, std::iter::empty(), [2026, 1, 1, 0, 0, 0], 1);
        assert!(out.contains("exception with no record (thread 1)\nstack:\n"), "{out}");
    }

    #[test]
    fn a_long_record_is_cut_off_rather_than_overflowing() {
        let mut text = Text::new();
        for _ in 0..1000 {
            let _ = text.write_str("0123456789");
        }
        assert_eq!(text.as_bytes().len(), 4096);
    }

    #[test]
    fn records_are_appended_and_stop_once_the_log_is_full() {
        use std::os::windows::ffi::OsStrExt as _;
        let dir = std::env::temp_dir().join(format!("jo-crashlog-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("overlay.fault.log");
        std::fs::write(&path, "2026-12-01 11:09:51\npanic at somewhere\n").unwrap();
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        append(&wide, b"one\n");
        append(&wide, b"two\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "2026-12-01 11:09:51\npanic at somewhere\none\ntwo\n");
        std::fs::write(&path, vec![b'x'; MAX_LOG as usize]).unwrap();
        append(&wide, b"three\n");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_LOG as u64, "a full log is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
