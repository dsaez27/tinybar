use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, COLORREF, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromPoint, SetWindowRgn, HGDIOBJ, HRGN,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, FindWindowExW, GetClassNameW, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, IsZoomed, PostMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, GWL_STYLE,
    HWND_BOTTOM, HWND_TOPMOST, LWA_ALPHA, SM_CXSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SPIF_SENDCHANGE, SPI_GETWORKAREA, SPI_SETWORKAREA, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WA_INACTIVE, WM_ACTIVATE, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_TRANSPARENT, WS_THICKFRAME,
};

use crate::config::BarMode;

static NATIVE_HIDDEN: AtomicBool = AtomicBool::new(false);
static PRIMARY_TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// Serializes hide/restore/ensure/suppress so a panic-hook restore cannot race
/// with a WinEvent suppress on another path (check-then-act must be atomic).
fn tray_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// try_lock (never blocks): if another path on this same thread already holds
/// it (e.g. panic during hide), restoring must proceed unlocked rather than
/// deadlock. Poisoned locks are recovered via into_inner.
fn lock_trays() -> Option<MutexGuard<'static, ()>> {
    use std::sync::TryLockError;
    match tray_lock().try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Original state of a native tray window, captured before the first hide so
/// restore can put back exactly what was there (position/size/style/visibility).
struct SavedTray {
    raw: isize,
    rect: RECT,
    exstyle: isize,
    visible: bool,
    enabled: bool,
}

fn saved_trays() -> &'static Mutex<Vec<SavedTray>> {
    static SAVED: OnceLock<Mutex<Vec<SavedTray>>> = OnceLock::new();
    SAVED.get_or_init(|| Mutex::new(Vec::new()))
}

fn saved_workarea() -> &'static Mutex<Option<RECT>> {
    static WA: OnceLock<Mutex<Option<RECT>>> = OnceLock::new();
    WA.get_or_init(|| Mutex::new(None))
}

unsafe fn save_tray_state(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    let mut list = saved_trays().lock().unwrap_or_else(|e| e.into_inner());
    if list.iter().any(|s| s.raw == raw) {
        return;
    }
    let mut rect = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rect);
    list.push(SavedTray {
        raw,
        rect,
        exstyle: GetWindowLongPtrW(hwnd, GWL_EXSTYLE),
        visible: IsWindowVisible(hwnd).as_bool(),
        enabled: IsWindowEnabled(hwnd).as_bool(),
    });
}

fn take_saved_tray(raw: isize) -> Option<SavedTray> {
    let mut list = saved_trays().lock().unwrap_or_else(|e| e.into_inner());
    list.iter()
        .position(|s| s.raw == raw)
        .map(|i| list.remove(i))
}

unsafe fn save_workarea_once() {
    let mut slot = saved_workarea().lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let mut rc = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            *slot = Some(rc);
        }
    }
}

unsafe fn restore_saved_workarea() {
    let saved = {
        let mut slot = saved_workarea().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    if let Some(mut rc) = saved {
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut c_void),
            SPIF_SENDCHANGE,
        );
    }
    // No saved work area (e.g. --restore from a fresh process): leave it alone
    // instead of forcing a 48px reservation the user never asked for.
}

unsafe fn is_own_process_hwnd(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    pid != 0 && pid == GetCurrentProcessId()
}

/// Finds Windows Explorer's real primary `Shell_TrayWnd`, skipping any `"Shell_TrayWnd"`
/// notification proxy window owned by TinyBar itself.
pub fn find_explorer_tray_hwnd() -> Option<HWND> {
    unsafe {
        let mut prev = HWND::default();
        while let Ok(hwnd) = FindWindowExW(HWND::default(), prev, w!("Shell_TrayWnd"), None) {
            if hwnd.is_invalid() {
                break;
            }
            if !is_own_process_hwnd(hwnd) {
                return Some(hwnd);
            }
            prev = hwnd;
        }
    }
    None
}

pub fn is_native_tray_hwnd(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() || is_own_process_hwnd(hwnd) {
            return false;
        }
    }
    let raw = PRIMARY_TRAY_HWND.load(Ordering::Relaxed);
    if raw != 0 && hwnd.0 as isize == raw {
        return true;
    }
    unsafe { tray_class_is_native(hwnd) }
}

/// Returns the monitor bounding rectangle containing `(x, y)` (for multi-monitor popup clamping).
pub fn monitor_rect_at(x: i32, y: i32) -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return mi.rcMonitor;
        }
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    }
}

/// Returns the effective DPI of the monitor containing `(x, y)` (for mixed-DPI multi-monitor popups).
pub fn monitor_dpi_at(x: i32, y: i32) -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x >= 96
        {
            return dpi_x as f32;
        }
    }
    96.0
}

/// Reliably activates a topmost popup opened from a NOACTIVATE taskbar without sending Alt taps.
pub fn activate_popup(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_thread = if fg.is_invalid() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let cur_thread = GetCurrentThreadId();
        let attached = fg_thread != 0
            && fg_thread != cur_thread
            && AttachThreadInput(cur_thread, fg_thread, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_thread, fg_thread, false);
        }
    }
}

/// Returns `true` if a non-desktop, non-TinyBar foreground window covers `mon_rc` (fullscreen game/video).
pub fn is_foreground_fullscreen(own_hwnd: HWND, mon_rc: RECT) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == own_hwnd || !IsWindowVisible(fg).as_bool() {
            return false;
        }
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut class_buf);
        if len > 0 {
            let cls = String::from_utf16_lossy(&class_buf[..len as usize]);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "TinyStartMenuClass"
                    | "TinyStartPaletteClass"
                    | "TinySettingsWindowClass"
                    | "TinyQuickSettingsClass"
                    | "TinyCalendarClass"
                    | "TinyTrayFlyoutClass"
                    | "TinyGlassMenuClass"
            ) {
                return false;
            }
        }
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        // Normal maximized windows (with caption/resize frame) are NOT true fullscreen apps.
        // Without this check, auto_hide=true (work area == full monitor) hides the bar on every maximized app.
        if IsZoomed(fg).as_bool() && (style & (WS_CAPTION.0 | WS_THICKFRAME.0)) != 0 {
            return false;
        }
        let mut rc = RECT::default();
        if GetWindowRect(fg, &mut rc).is_err() {
            return false;
        }
        // Only treat the foreground window as fullscreen if it actually covers `mon_rc`
        // (1px tolerance handles DPI-rounded borderless fullscreen windows; maximized windows
        // stop at the work area bottom above TinyBar so they are never hidden).
        rc.left <= mon_rc.left + 1
            && rc.top <= mon_rc.top + 1
            && rc.right >= mon_rc.right - 1
            && rc.bottom >= mon_rc.bottom - 1
    }
}

unsafe fn tray_class_is_native(hwnd: HWND) -> bool {
    if is_own_process_hwnd(hwnd) {
        return false;
    }
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd"
}

unsafe fn virtual_screen_bottom() -> i32 {
    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    if vh > 0 {
        vy + vh
    } else {
        GetSystemMetrics(SM_CYSCREEN)
    }
}

unsafe fn tray_needs_hide(hwnd: HWND) -> bool {
    // On Windows 11 24H2–26H2, Explorer clamps Shell_TrayWnd's hidden rect back to the screen bottom
    // even while SW_HIDE + EnableWindow(false) + 0x0 region are active; checking visibility/enabled
    // avoids redundantly re-hiding it every second while still catching any real wake-up instantly.
    IsWindowVisible(hwnd).as_bool() || IsWindowEnabled(hwnd).as_bool()
}

unsafe fn make_tray_invisible(hwnd: HWND) {
    let bottom = virtual_screen_bottom();
    // Capture original state BEFORE first hide so restore is faithful
    save_tray_state(hwnd);
    save_workarea_once();
    // 1. Disable input & interaction completely on native taskbar while TinyBar runs
    let _ = EnableWindow(hwnd, false);
    // 2. Apply 0x0 empty window region so DWM renders 0 pixels.
    //    SetWindowRgn takes ownership only on success; free the HRGN on failure.
    let empty_rgn = CreateRectRgn(0, 0, 0, 0);
    if !empty_rgn.is_invalid() && SetWindowRgn(hwnd, empty_rgn, true) == 0 {
        let _ = DeleteObject(HGDIOBJ(empty_rgn.0));
    }
    // 3. Set 0 alpha + click-through + SW_HIDE + push off-screen to bottom
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let new_ex = ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
    let _ = ShowWindow(hwnd, SW_HIDE);
    let _ = SetWindowPos(
        hwnd,
        HWND_BOTTOM,
        0,
        bottom + 500,
        0,
        0,
        SWP_NOACTIVATE | SWP_NOSIZE | SWP_HIDEWINDOW,
    );
}

/// Instant guard called on WinEvents or timer: suppresses Shell_TrayWnd if Explorer wakes it.
pub fn ensure_native_taskbar_hidden() {
    let Some(_guard) = lock_trays() else {
        return;
    };
    if !NATIVE_HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    unsafe {
        if let Some(hwnd) = find_explorer_tray_hwnd() {
            PRIMARY_TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            if tray_needs_hide(hwnd) {
                make_tray_invisible(hwnd);
            }
        }
        let mut prev = HWND::default();
        while let Ok(hwnd) = FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), None)
        {
            if hwnd.is_invalid() {
                break;
            }
            if tray_needs_hide(hwnd) {
                make_tray_invisible(hwnd);
            }
            prev = hwnd;
        }
    }
}

/// Immediately re-hides a specific native tray HWND ONLY if it became visible (prevents loops).
pub fn suppress_tray_hwnd_now(hwnd: HWND) {
    let Some(_guard) = lock_trays() else {
        return;
    };
    if !NATIVE_HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    unsafe {
        // Revalidate: a recycled HWND must never be hidden by mistake
        if IsWindow(hwnd).as_bool() && tray_class_is_native(hwnd) && tray_needs_hide(hwnd) {
            make_tray_invisible(hwnd);
        }
    }
}

unsafe fn make_tray_visible(hwnd: HWND) {
    let saved = take_saved_tray(hwnd.0 as isize);
    let _ = EnableWindow(hwnd, saved.as_ref().map(|s| s.enabled).unwrap_or(true));
    let _ = SetWindowRgn(hwnd, HRGN::default(), true);
    if let Some(s) = &saved {
        // Faithful restore: exact style, visibility and geometry captured before hiding
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, s.exstyle);
        if (s.exstyle as u32 & WS_EX_LAYERED.0) != 0 {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        let _ = ShowWindow(hwnd, if s.visible { SW_SHOW } else { SW_HIDE });
        let mut flags = SWP_NOACTIVATE | SWP_NOZORDER;
        if s.visible {
            flags |= SWP_SHOWWINDOW;
        } else {
            flags |= SWP_HIDEWINDOW;
        }
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            s.rect.left,
            s.rect.top,
            s.rect.right - s.rect.left,
            s.rect.bottom - s.rect.top,
            flags,
        );
    } else {
        // No saved state (e.g. `tinybar.exe --restore` from a fresh process):
        // restore visibility and if still pushed off-screen, bring it back to the primary bottom.
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let new_ex = (ex | WS_EX_LAYERED.0) & !WS_EX_TRANSPARENT.0;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        // Only force primary-monitor reposition for Shell_TrayWnd (never stack Shell_SecondaryTrayWnd)
        let mut cls_buf = [0u16; 64];
        let clen = GetClassNameW(hwnd, &mut cls_buf);
        let is_primary_cls = clen > 0
            && String::from_utf16_lossy(&cls_buf[..clen as usize]) == "Shell_TrayWnd";
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok() {
            let vbottom = virtual_screen_bottom();
            let tray_h = (rc.bottom - rc.top).clamp(40, 80);
            if is_primary_cls {
                let screen_h = GetSystemMetrics(SM_CYSCREEN);
                let screen_w = GetSystemMetrics(SM_CXSCREEN);
                if rc.top >= screen_h {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        screen_h - tray_h,
                        screen_w,
                        tray_h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
            } else if rc.top >= vbottom {
                let mon = monitor_rect_at(rc.left, vbottom - 1);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    mon.left,
                    mon.bottom - tray_h,
                    (mon.right - mon.left).max(320),
                    tray_h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }
}

/// Disables and hides the native Windows primary & secondary taskbars while TinyBar runs.
pub fn hide_native_taskbar() {
    let _guard = lock_trays();
    unsafe {
        if let Some(hwnd) = find_explorer_tray_hwnd() {
            PRIMARY_TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            make_tray_invisible(hwnd);
        }
        let mut prev = HWND::default();
        while let Ok(hwnd) = FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), None)
        {
            if hwnd.is_invalid() {
                break;
            }
            make_tray_invisible(hwnd);
            prev = hwnd;
        }
        NATIVE_HIDDEN.store(true, Ordering::SeqCst);
    }
}

/// Always restores the native Windows taskbars and desktop work area.
pub fn restore_native_taskbar() {
    let _guard = lock_trays();
    unsafe {
        // Flip state FIRST so concurrent ensure/suppress cannot re-hide mid-restore
        NATIVE_HIDDEN.store(false, Ordering::SeqCst);
        PRIMARY_TRAY_HWND.store(0, Ordering::SeqCst);
        if let Some(hwnd) = find_explorer_tray_hwnd() {
            make_tray_visible(hwnd);
        }
        let mut prev = HWND::default();
        while let Ok(hwnd) = FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), None)
        {
            if hwnd.is_invalid() {
                break;
            }
            make_tray_visible(hwnd);
            prev = hwnd;
        }
        // Restore the exact work area captured before hiding (no-op if none saved)
        restore_saved_workarea();
    }
}

pub fn is_native_hidden() -> bool {
    NATIVE_HIDDEN.load(Ordering::SeqCst)
}

struct ResizeZoomedCtx {
    own_hwnd: HWND,
    work_rc: RECT,
    mon_rc: RECT,
}

unsafe extern "system" fn resize_zoomed_enum(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &*(lparam.0 as *const ResizeZoomedCtx);
    if hwnd == ctx.own_hwnd || !IsWindowVisible(hwnd).as_bool() || !IsZoomed(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut cls_buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut cls_buf);
    if len > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..len as usize]);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "TinyBarWindowClass"
                | "TinyStartMenuClass"
                | "TinyStartPaletteClass"
                | "TinySettingsWindowClass"
                | "TinyQuickSettingsClass"
                | "TinyCalendarClass"
                | "TinyTrayFlyoutClass"
                | "TinyGlassMenuClass"
                | "TinyPreviewClass"
                | "TinyPeekWindowClass"
                | "TinyPeekGlassClass"
        ) {
            return BOOL(1);
        }
    }
    let mut win_rc = RECT::default();
    if GetWindowRect(hwnd, &mut win_rc).is_err() {
        return BOOL(1);
    }
    let mut frame_rc = win_rc;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut frame_rc as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    );
    // Only adjust windows whose center lies on the primary monitor (handles both horizontal
    // and vertically stacked multi-monitor layouts without corrupting secondary monitors).
    let cx = (frame_rc.left + frame_rc.right) / 2;
    let cy = (frame_rc.top + frame_rc.bottom) / 2;
    if cx < ctx.mon_rc.left
        || cx >= ctx.mon_rc.right
        || cy < ctx.mon_rc.top
        || cy >= ctx.mon_rc.bottom
    {
        return BOOL(1);
    }
    let border_b = (win_rc.bottom - frame_rc.bottom).max(0);
    if (frame_rc.bottom - ctx.work_rc.bottom).abs() > 1 {
        let new_h = (ctx.work_rc.bottom + border_b) - win_rc.top;
        if new_h > 100 {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                win_rc.left,
                win_rc.top,
                win_rc.right - win_rc.left,
                new_h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
            );
        }
    }
    BOOL(1)
}

unsafe fn resize_maximized_windows_to_workarea(own_hwnd: HWND, work_rc: RECT, mon_rc: RECT) {
    let ctx = ResizeZoomedCtx {
        own_hwnd,
        work_rc,
        mon_rc,
    };
    let _ = EnumWindows(
        Some(resize_zoomed_enum),
        LPARAM(&ctx as *const ResizeZoomedCtx as isize),
    );
}

/// Deferred Win32 window-positioning & workarea-resize payload computed by `AppBarGuard`
/// so callers can execute `SetWindowPos` / `EnumWindows` AFTER dropping any `RefCell` borrow (Invariant 1).
#[derive(Clone, Copy)]
pub struct PendingBarPosition {
    pub hwnd: HWND,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub flags: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
    pub resize_workarea: Option<(RECT, RECT)>,
}

impl PendingBarPosition {
    pub fn apply(self) {
        unsafe {
            if let Some((work, mon)) = self.resize_workarea {
                resize_maximized_windows_to_workarea(self.hwnd, work, mon);
            }
            let want_visible = (self.flags.0 & SWP_HIDEWINDOW.0) == 0;
            let is_visible = IsWindowVisible(self.hwnd).as_bool();
            let mut cur_rc = RECT::default();
            let same_rect = GetWindowRect(self.hwnd, &mut cur_rc).is_ok()
                && cur_rc.left == self.x
                && cur_rc.top == self.y
                && (cur_rc.right - cur_rc.left) == self.w
                && (cur_rc.bottom - cur_rc.top) == self.h;
            if !same_rect || is_visible != want_visible {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    self.x,
                    self.y,
                    self.w,
                    self.h,
                    self.flags,
                );
            }
        }
    }
}

/// Manages desktop work-area reservation so maximized windows never overlap TinyBar,
/// without calling SHAppBarMessage (which wakes up Explorer's hidden Shell_TrayWnd).
pub struct AppBarGuard {
    hwnd: HWND,
    last_reserve_h: i32,
    last_screen_w: i32,
    last_screen_h: i32,
}

impl AppBarGuard {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            last_reserve_h: -1,
            last_screen_w: -1,
            last_screen_h: -1,
        }
    }

    pub fn unregister(&mut self) {
        // Undo the work-area reservation with the value captured before we
        // ever touched it (no-op when nothing was reserved/saved).
        unsafe {
            restore_saved_workarea();
        }
        self.last_reserve_h = -1;
        self.last_screen_w = -1;
        self.last_screen_h = -1;
    }

    /// Reserves screen bottom space via SPI_SETWORKAREA (primary monitor when not compact/auto-hide)
    /// and computes TinyBar's target rect on `mon_rc`. Returns a `PendingBarPosition` that the caller
    /// applies AFTER dropping any `RefCell` borrow (Invariant 1).
    #[allow(clippy::too_many_arguments)]
    pub fn update_position(
        &mut self,
        mode: BarMode,
        height_px: i32,
        margin_px: i32,
        desired_width_px: i32,
        compact_width: bool,
        auto_hide: bool,
        hide_offset_px: i32,
        mon_rc: RECT,
        keep_hidden_fullscreen: bool,
    ) -> PendingBarPosition {
        unsafe {
            let screen_w = (mon_rc.right - mon_rc.left).max(320);
            let screen_h = (mon_rc.bottom - mon_rc.top).max(240);
            let is_primary = mon_rc.left == 0 && mon_rc.top == 0;

            let reserve_h = if auto_hide || !is_primary || !is_native_hidden() {
                0
            } else {
                match mode {
                    BarMode::Floating => height_px + margin_px + 2,
                    BarMode::Edge => height_px,
                }
            };

            let mut resize_workarea: Option<(RECT, RECT)> = None;
            if is_native_hidden() && is_primary {
                let prim_w = GetSystemMetrics(SM_CXSCREEN);
                let prim_h = GetSystemMetrics(SM_CYSCREEN);
                let expected_bottom = (prim_h - reserve_h).max(200);
                let mut cur_wa = RECT::default();
                let wa_drifted = SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    Some(&mut cur_wa as *mut RECT as *mut c_void),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok()
                    && (cur_wa.left != 0
                        || cur_wa.top != 0
                        || cur_wa.right != prim_w
                        || cur_wa.bottom != expected_bottom);

                let config_changed = reserve_h != self.last_reserve_h
                    || screen_w != self.last_screen_w
                    || screen_h != self.last_screen_h;

                if wa_drifted || config_changed {
                    self.last_reserve_h = reserve_h;
                    self.last_screen_w = prim_w;
                    self.last_screen_h = prim_h;
                    save_workarea_once();
                    let mut work = RECT {
                        left: 0,
                        top: 0,
                        right: prim_w,
                        bottom: expected_bottom,
                    };
                    let prim_mon = RECT {
                        left: 0,
                        top: 0,
                        right: prim_w,
                        bottom: prim_h,
                    };
                    // Use fWinIni = 0 while TinyBar is active so Explorer doesn't immediately
                    // hear SPIF_SENDCHANGE and reset the work area back to its hidden taskbar.
                    let _ = SystemParametersInfoW(
                        SPI_SETWORKAREA,
                        0,
                        Some(&mut work as *mut RECT as *mut c_void),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    );
                    // Only resize maximized windows when TinyBar's reservation or monitor
                    // geometry actually changed; doing so on repeated Explorer work-area drift
                    // causes maximized apps (Brave, Explorer, Task Manager) to flicker in a loop.
                    if config_changed {
                        resize_workarea = Some((work, prim_mon));
                    }
                }
            }

            let (win_x, base_y, win_w, win_h) = match mode {
                BarMode::Floating => {
                    let max_w = (screen_w - margin_px * 2).max(260);
                    let w = if compact_width {
                        desired_width_px.clamp(220, max_w)
                    } else {
                        max_w
                    };
                    let x = mon_rc.left + (screen_w - w) / 2;
                    let y = mon_rc.bottom - height_px - margin_px;
                    (x, y, w, height_px)
                }
                BarMode::Edge => {
                    if compact_width {
                        let w = desired_width_px.clamp(220, screen_w);
                        let x = mon_rc.left + (screen_w - w) / 2;
                        (x, mon_rc.bottom - height_px, w, height_px)
                    } else {
                        (mon_rc.left, mon_rc.bottom - height_px, screen_w, height_px)
                    }
                }
            };

            let win_y = base_y + hide_offset_px;
            // Never pass SWP_SHOWWINDOW while hidden behind a fullscreen app!
            let flags = if keep_hidden_fullscreen {
                SWP_NOACTIVATE | SWP_HIDEWINDOW
            } else {
                SWP_NOACTIVATE | SWP_SHOWWINDOW
            };

            PendingBarPosition {
                hwnd: self.hwnd,
                x: win_x,
                y: win_y,
                w: win_w,
                h: win_h,
                flags,
                resize_workarea,
            }
        }
    }
}

impl Drop for AppBarGuard {
    fn drop(&mut self) {
        self.unregister();
    }
}

fn utf16_eq_ascii(slice: &[u16], ascii: &str) -> bool {
    slice.len() == ascii.len() && slice.iter().zip(ascii.bytes()).all(|(&u, b)| u == b as u16)
}

/// Immediately hides `hwnd` if it belongs to `StartMenuExperienceHost.exe`
/// or `SearchHost.exe` while TinyBar is replacing the native Windows taskbar.
pub fn dismiss_native_start_menu_hwnd(hwnd: HWND) -> bool {
    if !NATIVE_HIDDEN.load(Ordering::Acquire) || hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut cls = [0u16; 64];
        let clen = GetClassNameW(hwnd, &mut cls);
        if clen <= 0 {
            return false;
        }
        let clen = (clen as usize).min(cls.len());
        if !(utf16_eq_ascii(&cls[..clen], "Windows.UI.Core.CoreWindow")
            || utf16_eq_ascii(&cls[..clen], "XamlExplorerHostIslandWindow")
            || utf16_eq_ascii(&cls[..clen], "ApplicationFrameWindow"))
        {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc_h);
        if !ok || len == 0 {
            return false;
        }
        let exe = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
        if exe.ends_with("\\startmenuexperiencehost.exe") || exe.ends_with("\\searchhost.exe") {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = PostMessageW(hwnd, WM_ACTIVATE, WPARAM(WA_INACTIVE as usize), LPARAM(0));
            return true;
        }
    }
    false
}

/// Checks whether the current foreground window is the native Windows Start Menu
/// (`StartMenuExperienceHost.exe`) and suppresses it when TinyBar replaces the native bar.
pub fn dismiss_native_start_menu_if_open() -> bool {
    if !NATIVE_HIDDEN.load(Ordering::Acquire) {
        return false;
    }
    let fg = unsafe { GetForegroundWindow() };
    dismiss_native_start_menu_hwnd(fg)
}

