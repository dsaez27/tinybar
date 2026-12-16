use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn, HRGN};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetSystemMetrics, GetWindowLongPtrW, IsWindowVisible,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    GWL_EXSTYLE, HWND_BOTTOM, HWND_TOPMOST, LWA_ALPHA, SM_CXSCREEN, SM_CYSCREEN, SPIF_SENDCHANGE,
    SPI_SETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

use crate::config::BarMode;

static NATIVE_HIDDEN: AtomicBool = AtomicBool::new(false);

unsafe fn make_tray_invisible(hwnd: HWND) {
    // 1. Apply 0x0 empty window region so DWM renders 0 pixels even if Explorer wakes it up
    let empty_rgn = CreateRectRgn(0, 0, 0, 0);
    if !empty_rgn.is_invalid() {
        let _ = SetWindowRgn(hwnd, empty_rgn, true);
    }
    // 2. Also set 0 alpha + click-through + SW_HIDE + send to bottom
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let new_ex = ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
    let _ = ShowWindow(hwnd, SW_HIDE);
    let _ = SetWindowPos(
        hwnd,
        HWND_BOTTOM,
        0,
        0,
        0,
        0,
        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
    );
}

/// Fast (<5µs) guard: if Explorer tries to re-show the native taskbar, suppress it immediately.
pub fn ensure_native_taskbar_hidden() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.is_invalid() && IsWindowVisible(hwnd).as_bool() {
                make_tray_invisible(hwnd);
            }
        }
        let mut prev = HWND::default();
        while let Ok(hwnd) = FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), None)
        {
            if hwnd.is_invalid() {
                break;
            }
            if IsWindowVisible(hwnd).as_bool() {
                make_tray_invisible(hwnd);
            }
            prev = hwnd;
        }
    }
}

unsafe fn make_tray_visible(hwnd: HWND) {
    // Restore full window region (NULL HRGN)
    let _ = SetWindowRgn(hwnd, HRGN::default(), true);
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let new_ex = (ex | WS_EX_LAYERED.0) & !WS_EX_TRANSPARENT.0;
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
}

/// Hides the native Windows primary & secondary taskbars using 0-alpha click-through
/// instead of SW_HIDE, so Windows 11 Start Menu, Win+A, Win+N, and System Tray keep working!
pub fn hide_native_taskbar() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.is_invalid() {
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
    unsafe {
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
        // Restore standard work area (leaving 48px for Windows 11 taskbar)
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: screen_w,
            bottom: (screen_h - 48).max(200),
        };
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut c_void),
            SPIF_SENDCHANGE,
        );
        NATIVE_HIDDEN.store(false, Ordering::SeqCst);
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
}

impl AppBarGuard {
    pub fn new(hwnd: HWND, _callback_msg: u32) -> Self {
        Self {
            hwnd,
            last_reserve_h: -1,
        }
    }

    pub fn unregister(&mut self) {}

    /// Reserves screen bottom space via SPI_SETWORKAREA (or full screen when auto_hide is true)
    /// and positions TinyBar.
    pub fn update_position(
        &mut self,
        mode: BarMode,
        height_px: i32,
        margin_px: i32,
        desired_width_px: i32,
        compact_width: bool,
        auto_hide: bool,
        hide_offset_px: i32,
    ) -> (i32, i32, i32, i32) {
        unsafe {
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);

            let reserve_h = if auto_hide || compact_width {
                0
            } else {
                match mode {
                    BarMode::Floating => height_px + margin_px + 2,
                    BarMode::Edge => height_px,
                }
            };

            if reserve_h != self.last_reserve_h {
                self.last_reserve_h = reserve_h;
                let mut work = RECT {
                    left: 0,
                    top: 0,
                    right: screen_w,
                    bottom: (screen_h - reserve_h).max(200),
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
                    let x = (screen_w - w) / 2;
                    let y = screen_h - height_px - margin_px;
                    (x, y, w, height_px)
                }
                BarMode::Edge => {
                    if compact_width {
                        let w = desired_width_px.clamp(220, screen_w);
                        let x = (screen_w - w) / 2;
                        (x, screen_h - height_px, w, height_px)
                    } else {
                        (0, screen_h - height_px, screen_w, height_px)
                    }
                }
            };

            let win_y = base_y + hide_offset_px;
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                win_x,
                win_y,
                win_w,
                win_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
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

