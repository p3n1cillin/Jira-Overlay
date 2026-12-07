//! Everything the overlay asks of Windows, behind a trait so the UI can be
//! exercised without opening browsers or dialogs or playing sounds.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IDYES, LWA_ALPHA, MB_ICONASTERISK,
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MESSAGEBOX_STYLE,
    MessageBoxW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_LAYERED,
};
use windows::core::{HSTRING, PCWSTR, w};

/// A monitor's work area (excludes the taskbar), in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub trait Platform: Send + Sync {
    /// `webbrowser.open`: true when Windows accepted the URL.
    fn open_url(&self, url: &str) -> bool;
    /// `os.startfile` on a folder.
    fn open_folder(&self, path: &Path) -> io::Result<()>;
    /// Open a file with its associated app, falling back to Notepad.
    fn open_document(&self, path: &Path);
    /// The soft notification sound ("Sound alert").
    fn beep(&self);
    /// Windows asks apps to hold notifications (do not disturb / Focus
    /// assist, presentation mode or a full-screen app): no cards then.
    fn do_not_disturb(&self) -> bool {
        false
    }
    fn info(&self, title: &str, text: &str);
    fn error(&self, title: &str, text: &str);
    fn ask_yes_no(&self, title: &str, text: &str) -> bool;
    fn startup_enabled(&self) -> bool;
    /// False when Windows refused the change.
    fn set_startup(&self, enable: bool) -> bool;
    /// Work area of the monitor nearest to `(x, y)`.
    fn work_area(&self, x: i32, y: i32) -> Option<WorkArea>;
    /// Primary screen size in pixels.
    fn screen_size(&self) -> (i32, i32);
}

/// The real thing.
pub struct Windows {
    root: PathBuf,
    /// Owner window for message boxes (0 until the overlay exists).
    owner: AtomicIsize,
}

impl Windows {
    pub fn new(root: &Path) -> Self {
        Self { root: root.to_path_buf(), owner: AtomicIsize::new(0) }
    }

    pub fn set_owner(&self, hwnd: isize) {
        self.owner.store(hwnd, Ordering::SeqCst);
    }

    fn message(&self, title: &str, text: &str, style: MESSAGEBOX_STYLE) -> i32 {
        let owner = self.owner.load(Ordering::SeqCst);
        let hwnd = (owner != 0).then_some(HWND(owner as *mut _));
        // SAFETY: plain Win32 call with owned wide strings.
        unsafe {
            MessageBoxW(hwnd, &HSTRING::from(text), &HSTRING::from(title), style | MB_TOPMOST | MB_SETFOREGROUND).0
        }
    }
}

fn shell_open(target: &HSTRING) -> bool {
    // SAFETY: plain Win32 call with owned wide strings.
    let result = unsafe { ShellExecuteW(None, w!("open"), target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    result.0 as isize > 32
}

impl Platform for Windows {
    fn open_url(&self, url: &str) -> bool {
        shell_open(&HSTRING::from(url))
    }

    fn open_folder(&self, path: &Path) -> io::Result<()> {
        if shell_open(&HSTRING::from(path.as_os_str())) {
            Ok(())
        } else {
            Err(io::Error::other("Windows could not open the folder"))
        }
    }

    fn open_document(&self, path: &Path) {
        let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        if has_association(&ext) && shell_open(&HSTRING::from(path.as_os_str())) {
            return;
        }
        let _ = Command::new(system_binary("notepad.exe")).arg(path).spawn();
    }

    fn beep(&self) {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT, SND_SYSTEM};
        // Windows' own notification sound, quietly in the background; the
        // gentler "asterisk" beep if that sound is missing or switched off.
        // SAFETY: plain Win32 calls with a static wide string.
        unsafe {
            let flags = SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM;
            if !PlaySoundW(w!("Notification.Default"), None, flags).as_bool() {
                let _ = MessageBeep(MB_ICONASTERISK);
            }
        }
    }

    fn do_not_disturb(&self) -> bool {
        use windows::Win32::UI::Shell::{
            QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
            SHQueryUserNotificationState,
        };
        // SAFETY: plain Win32 query.
        let state = unsafe { SHQueryUserNotificationState() };
        state.is_ok_and(|s| {
            [QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME].contains(&s)
        })
    }

    fn info(&self, title: &str, text: &str) {
        self.message(title, text, MB_OK | MB_ICONINFORMATION);
    }

    fn error(&self, title: &str, text: &str) {
        self.message(title, text, MB_OK | MB_ICONERROR);
    }

    fn ask_yes_no(&self, title: &str, text: &str) -> bool {
        self.message(title, text, MB_YESNO | MB_ICONQUESTION) == IDYES.0
    }

    fn startup_enabled(&self) -> bool {
        std::env::current_exe().is_ok_and(|exe| jo_core::startup::enabled(&exe, &jo_core::startup::RunKey))
    }

    fn set_startup(&self, enable: bool) -> bool {
        let Ok(exe) = std::env::current_exe() else { return false };
        jo_core::startup::set_enabled(&self.root, &exe, enable, &mut jo_core::startup::RunKey).is_ok()
    }

    fn work_area(&self, x: i32, y: i32) -> Option<WorkArea> {
        // SAFETY: plain Win32 calls with a stack-allocated struct.
        unsafe {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return None;
            }
            let r = info.rcWork;
            Some(WorkArea { left: r.left, top: r.top, right: r.right, bottom: r.bottom })
        }
    }

    fn screen_size(&self) -> (i32, i32) {
        // SAFETY: plain Win32 calls.
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
    }
}

/// Whether Windows has anything registered to open `ext`: ShellExecute
/// "succeeds" silently with no association, so check first.
pub fn has_association(ext: &str) -> bool {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
    if ext.len() < 2 {
        return false;
    }
    let choice = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice");
    if RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(choice)
        .and_then(|k| k.get_value::<String, _>("ProgId"))
        .is_ok_and(|v| !v.is_empty())
    {
        return true;
    }
    RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey(ext)
        .and_then(|k| k.get_value::<String, _>(""))
        .is_ok_and(|v| !v.is_empty())
}

/// Fully-qualified path to a System32 binary, so nothing earlier in PATH
/// can stand in for it.
pub fn system_binary(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let candidate = root.join("System32").join(relative);
    if candidate.exists() { candidate } else { PathBuf::from(relative) }
}

// ---------------------------------------------------------------------------
// Window chrome helpers (the overlay's own HWND)
// ---------------------------------------------------------------------------

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut _)
}

/// Windows 11 rounded corners for a borderless window (no-op elsewhere).
pub fn round_corners(raw: isize, small: bool) {
    let pref: DWM_WINDOW_CORNER_PREFERENCE = if small { DWMWCP_ROUNDSMALL } else { DWMWCP_ROUND };
    // SAFETY: valid HWND owned by this process; pointer to a stack value.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd(raw),
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const pref).cast(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

/// Layered-window alpha (0..1), adding `WS_EX_LAYERED` if it was dropped.
pub fn set_alpha(raw: isize, alpha: f32) {
    let byte = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    if window_alpha(raw) == Some(byte) {
        return;
    }
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let style = GetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE);
        if style & WS_EX_LAYERED.0 as isize == 0 {
            SetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
        }
        let _ = SetLayeredWindowAttributes(hwnd(raw), windows::Win32::Foundation::COLORREF(0), byte, LWA_ALPHA);
    }
}

fn window_alpha(raw: isize) -> Option<u8> {
    use windows::Win32::UI::WindowsAndMessaging::{GetLayeredWindowAttributes, LAYERED_WINDOW_ATTRIBUTES_FLAGS};
    let mut byte = 0;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    // SAFETY: the optional output pointers refer to stack variables.
    unsafe { GetLayeredWindowAttributes(hwnd(raw), None, Some(&mut byte), Some(&mut flags)).ok()? };
    (flags == LWA_ALPHA).then_some(byte)
}

/// Never activate the window, even when clicked (notification cards: a
/// click acts on the card but leaves the keyboard focus where it was), and
/// keep it off Alt+Tab.
pub fn set_no_activate(raw: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW};
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let style = GetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE);
        let wanted = style | WS_EX_NOACTIVATE.0 as isize | WS_EX_TOOLWINDOW.0 as isize;
        if wanted != style {
            SetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE, wanted);
        }
    }
}

/// Bring the window to the front with the keyboard focus (quick view and
/// search, opened by the user).
pub fn focus(raw: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_SHOW, SetForegroundWindow};
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let _ = ShowWindow(hwnd(raw), SW_SHOW);
        let _ = SetForegroundWindow(hwnd(raw));
    }
}

/// The window that has the keyboard focus, whoever's it is.
pub fn foreground() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: plain Win32 query.
    let found = unsafe { GetForegroundWindow() };
    (!found.is_invalid()).then_some(found.0 as isize)
}

/// If `raw` still has the keyboard focus, give it to `previous`. Never
/// takes it from anything else.
pub fn give_focus_back(raw: isize, previous: Option<isize>) {
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible, SetForegroundWindow};
    let Some(previous) = previous.filter(|p| *p != raw) else { return };
    if foreground() != Some(raw) {
        return;
    }
    // SAFETY: plain Win32 calls; `previous` may have closed (or be another
    // app's), so it is checked first, and a stale handle only fails.
    unsafe {
        if IsWindow(Some(hwnd(previous))).as_bool() && IsWindowVisible(hwnd(previous)).as_bool() {
            let _ = SetForegroundWindow(hwnd(previous));
        }
    }
}

/// Let clicks fall through a (layered) window to whatever is behind it.
pub fn set_click_through(raw: isize, on: bool) {
    use windows::Win32::UI::WindowsAndMessaging::WS_EX_TRANSPARENT;
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let style = GetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE);
        let bit = WS_EX_TRANSPARENT.0 as isize;
        let wanted = if on { style | bit } else { style & !bit };
        if wanted != style {
            SetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE, wanted);
        }
    }
}

/// Map or unmap the window without activating it (an alert must never steal
/// keyboard focus).
pub fn set_mapped(raw: isize, mapped: bool) {
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let _ = ShowWindow(hwnd(raw), if mapped { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

/// Whether the window is showing (mapped), whatever its opacity.
pub fn is_window_visible(raw: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    // SAFETY: plain Win32 query on a window handle.
    unsafe { IsWindowVisible(hwnd(raw)).as_bool() }
}

/// `(x, y, w, h)` in physical pixels.
pub fn window_rect(raw: isize) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    // SAFETY: valid HWND; pointer to a stack value.
    unsafe { GetWindowRect(hwnd(raw), &mut r).ok()? };
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

pub fn set_window_rect(raw: isize, x: i32, y: i32, w: i32, h: i32) {
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let _ = SetWindowPos(hwnd(raw), None, x, y, w.max(1), h.max(1), SWP_NOACTIVATE | SWP_NOZORDER);
    }
}

/// Put the window above every ordinary window, without activating it.
fn raise_topmost(raw: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{HWND_TOPMOST, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE};
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    // SAFETY: valid HWND owned by this process.
    unsafe {
        let _ = SetWindowPos(hwnd(raw), Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
    }
}

/// Whether a visible ordinary window is stacked above this one. The window's
/// own `WS_EX_TOPMOST` can't tell: Windows has left it set on an overlay that
/// was behind everything else.
fn is_buried(raw: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GW_HWNDPREV, GetWindow, WS_EX_TOPMOST};
    let mut above = hwnd(raw);
    // Bounded: the stack can change during the walk.
    for _ in 0..4096 {
        // SAFETY: plain queries; a window that has closed only fails them.
        unsafe {
            let Ok(next) = GetWindow(above, GW_HWNDPREV) else { return false };
            above = next;
            if is_window_visible(above.0 as isize)
                && GetWindowLongPtrW(above, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize == 0
            {
                return true;
            }
        }
    }
    false
}

/// Reconcile the root overlay with its native window. Window style changes
/// can discard layered opacity, the native window can move independently, and
/// it can lose its place above other windows.
pub(crate) fn apply_overlay_window(raw: isize, rect: (i32, i32, i32, i32), alpha: f32, mapped: bool) {
    if window_rect(raw) != Some(rect) {
        set_window_rect(raw, rect.0, rect.1, rect.2, rect.3);
    }
    set_alpha(raw, alpha);
    let showing = is_window_visible(raw);
    if mapped && (!showing || is_buried(raw)) {
        raise_topmost(raw);
    }
    if showing != mapped {
        set_mapped(raw, mapped);
    }
}

/// Windows' "Animation effects" setting (`SPI_GETCLIENTAREAANIMATION`);
/// true when it can't be read.
pub fn animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    use windows::core::BOOL;
    let mut on = BOOL(1);
    // SAFETY: pointer to a stack BOOL, as this action expects.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_err() || on.as_bool()
}

/// What Windows and this session allow (see `profile`). Anything that
/// can't be read counts as allowed.
pub fn environment() -> crate::profile::Environment {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_REMOTESESSION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        SystemParametersInfoW,
    };
    let mut contrast = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: plain queries; each pointer is to a stack value of the type
    // (and, for the first, the size) its call expects.
    let (high_contrast, battery_saver, remote) = unsafe {
        let read = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&raw mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        (
            read.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON),
            GetSystemPowerStatus(&mut power).is_ok() && power.SystemStatusFlag == 1,
            GetSystemMetrics(SM_REMOTESESSION) != 0,
        )
    };
    crate::profile::Environment { animations: animations_enabled(), high_contrast, remote, battery_saver }
}

/// The colours of the user's Windows theme that a contrast theme sets.
pub fn system_colours() -> crate::theme::c::System {
    use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT};
    let read = |index| {
        // SAFETY: plain query.
        let [r, g, b, _] = unsafe { windows::Win32::Graphics::Gdi::GetSysColor(index) }.to_le_bytes();
        eframe::egui::Color32::from_rgb(r, g, b)
    };
    crate::theme::c::System {
        window: read(COLOR_WINDOW),
        text: read(COLOR_WINDOWTEXT),
        highlight: read(COLOR_HIGHLIGHT),
        highlight_text: read(COLOR_HIGHLIGHTTEXT),
    }
}

/// The notification area's small-icon size in pixels: Windows' metric at
/// the DPI of the monitor holding the taskbar (16 px at 100%, 24 at 150%).
pub fn tray_icon_size() -> u32 {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SM_CXSMICON};
    // SAFETY: plain Win32 queries with pointers to stack values.
    unsafe {
        let taskbar = FindWindowW(&HSTRING::from("Shell_TrayWnd"), PCWSTR::null()).unwrap_or_default();
        let monitor = MonitorFromWindow(taskbar, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96_u32, 96_u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
            dx = 96;
        }
        let metric = GetSystemMetricsForDpi(SM_CXSMICON, dx);
        if metric > 0 { metric as u32 } else { crate::tray_image::size_for_dpi(dx) }
    }
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    // SAFETY: pointer to a stack value.
    unsafe { GetCursorPos(&mut p).ok()? };
    Some((p.x, p.y))
}

/// Check the current primary button while dragging, even if its release
/// message went to another window when capture changed.
pub fn primary_mouse_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::SM_SWAPBUTTON;
    // SAFETY: both calls only query Windows input state.
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) == 0 { VK_LBUTTON } else { VK_RBUTTON };
        GetAsyncKeyState(i32::from(button.0)) < 0
    }
}

/// A top-level window of this process with exactly this title (used to
/// give secondary egui windows the same rounded chrome).
pub fn find_own_window(title: &str) -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
    // SAFETY: plain Win32 calls with an owned wide string.
    unsafe {
        let found = FindWindowW(PCWSTR::null(), &HSTRING::from(title)).ok()?;
        let mut pid = 0_u32;
        GetWindowThreadProcessId(found, Some(&mut pid));
        (pid == std::process::id()).then_some(found.0 as isize)
    }
}

/// Raw HWND of an eframe window handle.
pub fn hwnd_of(handle: &impl raw_window_handle::HasWindowHandle) -> Option<isize> {
    match handle.window_handle().ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestWindow(HWND);
    impl TestWindow {
        /// A hidden Windows control with no parent and no user data.
        fn new((x, y, w, h): (i32, i32, i32, i32)) -> Self {
            use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_POPUP};
            let style = WINDOW_EX_STYLE(0);
            // SAFETY: a system window class and static strings.
            let made =
                unsafe { CreateWindowExW(style, w!("STATIC"), w!(""), WS_POPUP, x, y, w, h, None, None, None, None) };
            Self(made.unwrap())
        }
    }
    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: this test owns the window on this thread.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0) };
        }
    }

    #[test]
    fn root_window_returns_above_ordinary_windows() {
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOMOVE, SWP_NOSIZE, WS_EX_TOPMOST};
        // Far off every screen: they are really shown.
        let place = (-30000, -30000, 20, 20);
        let (overlay, ordinary) = (TestWindow::new(place), TestWindow::new(place));
        let raw = overlay.0.0 as isize;
        let bury = || {
            // SAFETY: both windows belong to this test. Windows clears the
            // flag when it lowers the window, so put it back, as was seen.
            unsafe {
                SetWindowPos(overlay.0, Some(ordinary.0), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
                    .unwrap();
                let style = GetWindowLongPtrW(overlay.0, GWL_EXSTYLE);
                SetWindowLongPtrW(overlay.0, GWL_EXSTYLE, style | WS_EX_TOPMOST.0 as isize);
            }
            assert!(is_buried(raw));
        };
        set_mapped(ordinary.0.0 as isize, true);

        bury();
        apply_overlay_window(raw, place, 0.95, true);
        assert!(is_window_visible(raw) && !is_buried(raw), "showing it puts it on top");
        bury();
        apply_overlay_window(raw, place, 0.95, true);
        assert!(!is_buried(raw), "and it comes back while it is showing");
        bury();
        apply_overlay_window(raw, place, 0.0, false);
        assert!(!is_window_visible(raw) && is_buried(raw), "a hidden overlay is left alone");
    }

    #[test]
    fn root_window_recovers_its_position_and_opacity_after_native_changes() {
        let window = TestWindow::new((1650, 804, 260, 218));
        let raw = window.0.0 as isize;
        let resting = (1650, 804, 260, 218);
        apply_overlay_window(raw, resting, 0.95, false);
        assert_eq!(window_alpha(raw), Some(242));
        set_window_rect(raw, 1650, 814, 260, 218);
        // SAFETY: mimic a backend style update on the test's own window.
        unsafe {
            let style = GetWindowLongPtrW(window.0, GWL_EXSTYLE);
            SetWindowLongPtrW(window.0, GWL_EXSTYLE, style & !(WS_EX_LAYERED.0 as isize));
        }
        assert_eq!(window_rect(raw), Some((1650, 814, 260, 218)));
        assert_eq!(window_alpha(raw), None);

        apply_overlay_window(raw, resting, 0.95, false);
        assert_eq!(window_rect(raw), Some(resting));
        assert_eq!(window_alpha(raw), Some(242));
        assert!(!is_window_visible(raw));
    }

    #[test]
    fn associations() {
        assert!(!has_association(".fake9182nope"), "an extension that plainly doesn't exist has no association");
        assert!(has_association(".txt"), "a real, universally-associated extension is detected");
    }

    #[test]
    fn notepad_is_fully_qualified() {
        let path = system_binary("notepad.exe");
        assert!(path.is_absolute(), "{path:?}");
        assert!(path.to_string_lossy().to_lowercase().ends_with("notepad.exe"));
    }

    #[test]
    fn animation_and_notification_state_read() {
        // Whatever the machine says, reading these never fails or panics.
        let _ = animations_enabled();
        let _ = Windows::new(Path::new(".")).do_not_disturb();
    }

    #[test]
    fn monitors_resolve_anywhere() {
        let p = Windows::new(Path::new("."));
        for (x, y) in [(0, 0), (-5000, -5000), (99999, 99999)] {
            let r = p.work_area(x, y).expect("a monitor is found");
            assert!(r.right > r.left && r.bottom > r.top, "({x}, {y}) -> {r:?}");
        }
    }
}
