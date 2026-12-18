use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromPoint, SetWindowRgn, HGDIOBJ, HRGN,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, IsWindow, IsWindowVisible, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, HWND_BOTTOM,
    HWND_TOPMOST, LWA_ALPHA, SM_CXSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPIF_SENDCHANGE, SPI_GETWORKAREA, SPI_SETWORKAREA, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WS_EX_LAYERED, WS_EX_TRANSPARENT,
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

pub fn is_native_tray_hwnd(hwnd: HWND) -> bool {
    let raw = PRIMARY_TRAY_HWND.load(Ordering::Relaxed);
    if raw != 0 && hwnd.0 as isize == raw && unsafe { IsWindow(hwnd).as_bool() } {
        return true;
    }
    unsafe { IsWindow(hwnd).as_bool() && tray_class_is_native(hwnd) }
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
                    | "TinyStartPaletteClass"
                    | "TinySettingsWindowClass"
                    | "TinyQuickSettingsClass"
            ) {
                return false;
            }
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
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    let bottom = virtual_screen_bottom();
    IsWindowVisible(hwnd).as_bool() || rc.top < bottom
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
    let _guard = lock_trays();
    if !NATIVE_HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.is_invalid() {
                PRIMARY_TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
                if tray_needs_hide(hwnd) {
                    make_tray_invisible(hwnd);
                }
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
    let _guard = lock_trays();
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
        if is_primary_cls {
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                let screen_h = GetSystemMetrics(SM_CYSCREEN);
                let screen_w = GetSystemMetrics(SM_CXSCREEN);
                let tray_h = (rc.bottom - rc.top).clamp(40, 80);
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
            }
        }
    }
}

/// Disables and hides the native Windows primary & secondary taskbars while TinyBar runs.
pub fn hide_native_taskbar() {
    let _guard = lock_trays();
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.is_invalid() {
                PRIMARY_TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
                make_tray_invisible(hwnd);
            }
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
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.is_invalid() {
                make_tray_visible(hwnd);
            }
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

/// Manages desktop work-area reservation so maximized windows never overlap TinyBar,
/// without calling SHAppBarMessage (which wakes up Explorer's hidden Shell_TrayWnd).
pub struct AppBarGuard {
    hwnd: HWND,
    last_reserve_h: i32,
    last_screen_w: i32,
    last_screen_h: i32,
}

impl AppBarGuard {
    pub fn new(hwnd: HWND, _callback_msg: u32) -> Self {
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
    /// and positions TinyBar on the active monitor's `mon_rc`.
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
    ) -> (i32, i32, i32, i32) {
        unsafe {
            let screen_w = (mon_rc.right - mon_rc.left).max(320);
            let screen_h = (mon_rc.bottom - mon_rc.top).max(240);
            let is_primary = mon_rc.left == 0 && mon_rc.top == 0;

            let reserve_h = if auto_hide || compact_width || !is_primary || !is_native_hidden() {
                0
            } else {
                match mode {
                    BarMode::Floating => height_px + margin_px + 2,
                    BarMode::Edge => height_px,
                }
            };

            if is_native_hidden()
                && (reserve_h != self.last_reserve_h
                    || (is_primary
                        && (screen_w != self.last_screen_w || screen_h != self.last_screen_h)))
            {
                let prim_w = GetSystemMetrics(SM_CXSCREEN);
                let prim_h = GetSystemMetrics(SM_CYSCREEN);
                self.last_reserve_h = reserve_h;
                self.last_screen_w = prim_w;
                self.last_screen_h = prim_h;
                save_workarea_once();
                let mut work = RECT {
                    left: 0,
                    top: 0,
                    right: prim_w,
                    bottom: (prim_h - reserve_h).max(200),
                };
                let _ = SystemParametersInfoW(
                    SPI_SETWORKAREA,
                    0,
                    Some(&mut work as *mut RECT as *mut c_void),
                    SPIF_SENDCHANGE,
                );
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
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                win_x,
                win_y,
                win_w,
                win_h,
                flags,
            );

            (win_x, win_y, win_w, win_h)
        }
    }
}

impl Drop for AppBarGuard {
    fn drop(&mut self) {
        self.unregister();
    }
}

