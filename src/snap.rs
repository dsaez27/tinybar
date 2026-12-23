use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmSetWindowAttribute, DWMNCRP_DISABLED,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_NCRENDERING_POLICY, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongW, GetWindowRect,
    IsIconic, IsWindow, IsWindowVisible, KillTimer, RegisterClassExW, SetTimer, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MAXIMIZE, WM_ERASEBKGND, WM_NCACTIVATE, WM_PAINT,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP, WS_THICKFRAME,
};

use crate::config::AccentPreset;
use crate::theme::{palette, rgba};

const TIMER_SNAP_POLL: usize = 71;
const SNAP_POLL_MS: u32 = 16;
const EDGE_PX: i32 = 14;
const CORNER_PX: i32 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapZone {
    Left,
    Right,
    TopMaximize,
    TopLeft,
    BottomLeft,
    TopRight,
    BottomRight,
}

/// Detects which snap zone (and target rectangle inside `work`) the cursor falls into.
pub fn detect_snap_zone(cursor: POINT, work: RECT) -> Option<(SnapZone, RECT)> {
    let w = work.right - work.left;
    let h = work.bottom - work.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    let mid_x = work.left + w / 2;
    let mid_y = work.top + h / 2;

    if cursor.x <= work.left + EDGE_PX {
        if cursor.y <= work.top + CORNER_PX {
            return Some((
                SnapZone::TopLeft,
                RECT {
                    left: work.left,
                    top: work.top,
                    right: mid_x,
                    bottom: mid_y,
                },
            ));
        }
        if cursor.y >= work.bottom - CORNER_PX {
            return Some((
                SnapZone::BottomLeft,
                RECT {
                    left: work.left,
                    top: mid_y,
                    right: mid_x,
                    bottom: work.bottom,
                },
            ));
        }
        return Some((
            SnapZone::Left,
            RECT {
                left: work.left,
                top: work.top,
                right: mid_x,
                bottom: work.bottom,
            },
        ));
    }

    if cursor.x >= work.right - EDGE_PX {
        if cursor.y <= work.top + CORNER_PX {
            return Some((
                SnapZone::TopRight,
                RECT {
                    left: mid_x,
                    top: work.top,
                    right: work.right,
                    bottom: mid_y,
                },
            ));
        }
        if cursor.y >= work.bottom - CORNER_PX {
            return Some((
                SnapZone::BottomRight,
                RECT {
                    left: mid_x,
                    top: mid_y,
                    right: work.right,
                    bottom: work.bottom,
                },
            ));
        }
        return Some((
            SnapZone::Right,
            RECT {
                left: mid_x,
                top: work.top,
                right: work.right,
                bottom: work.bottom,
            },
        ));
    }

    if cursor.y <= work.top + EDGE_PX {
        return Some((SnapZone::TopMaximize, work));
    }

    None
}

/// Compensates `target` for invisible DWM drop-shadow borders (`frame_rc` vs `win_rc`)
/// so snapped windows sit flush against monitor edges and TinyBar's work area.
pub fn adjust_rect_for_dwm_frame(target: RECT, win_rc: RECT, frame_rc: RECT) -> RECT {
    let left_pad = frame_rc.left - win_rc.left;
    let top_pad = frame_rc.top - win_rc.top;
    let right_pad = win_rc.right - frame_rc.right;
    let bottom_pad = win_rc.bottom - frame_rc.bottom;
    RECT {
        left: target.left - left_pad,
        top: target.top - top_pad,
        right: target.right + right_pad,
        bottom: target.bottom + bottom_pad,
    }
}

struct SnapOverlayState {
    hwnd: HWND,
    _d2d: ID2D1Factory,
    rt: ID2D1HwndRenderTarget,
    dragging_hwnd: Option<HWND>,
    saw_lbutton_down: bool,
    active_zone: Option<(SnapZone, RECT)>,
    visible: bool,
    width_px: u32,
    height_px: u32,
    accent: AccentPreset,
    dark: bool,
}

thread_local! {
    static SNAP_STATE: RefCell<Option<SnapOverlayState>> = const { RefCell::new(None) };
    static SNAP_THEME: RefCell<(AccentPreset, bool)> = const { RefCell::new((AccentPreset::FluentBlue, true)) };
}

impl SnapOverlayState {
    fn paint(&mut self) {
        let w = self.width_px as f32;
        let h = self.height_px as f32;
        let pal = palette(self.accent, self.dark, 0);
        let sc = unsafe { (GetDpiForWindow(self.hwnd) as f32 / 96.0).max(1.0) };

        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            if self.visible && w > 24.0 && h > 24.0 {
                let inset = (8.0 * sc).round();
                let radius = 10.0 * sc;
                let stroke = (2.0 * sc).max(1.5);
                let fill_col = rgba(pal.accent.r, pal.accent.g, pal.accent.b, 0.18);
                let border_col = rgba(pal.accent.r, pal.accent.g, pal.accent.b, 0.85);
                let rim_col = rgba(1.0, 1.0, 1.0, if self.dark { 0.30 } else { 0.55 });

                if let (Ok(fill_b), Ok(border_b), Ok(rim_b)) = (
                    self.rt.CreateSolidColorBrush(&fill_col, None),
                    self.rt.CreateSolidColorBrush(&border_col, None),
                    self.rt.CreateSolidColorBrush(&rim_col, None),
                ) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: inset,
                            top: inset,
                            right: (w - inset).max(inset + 4.0),
                            bottom: (h - inset).max(inset + 4.0),
                        },
                        radiusX: radius,
                        radiusY: radius,
                    };
                    self.rt.FillRoundedRectangle(&rr, &fill_b);
                    self.rt.DrawRoundedRectangle(&rr, &border_b, stroke, None);

                    let inner_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: rr.rect.left + stroke * 0.75,
                            top: rr.rect.top + stroke * 0.75,
                            right: rr.rect.right - stroke * 0.75,
                            bottom: rr.rect.bottom - stroke * 0.75,
                        },
                        radiusX: (radius - 1.0).max(2.0),
                        radiusY: (radius - 1.0).max(2.0),
                    };
                    self.rt.DrawRoundedRectangle(&inner_rr, &rim_b, 1.0, None);
                }
            }

            let _ = self.rt.EndDraw(None, None);
        }
    }
}

unsafe extern "system" fn snap_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND | WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            SNAP_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_TIMER if wparam.0 == TIMER_SNAP_POLL => {
            poll_snap_state();
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn ensure_overlay() -> bool {
    let already = SNAP_STATE.with(|c| c.borrow().is_some());
    if already {
        return true;
    }

    let Ok(hinstance) = GetModuleHandleW(None) else {
        return false;
    };
    let cls = w!("TinySnapOverlayClass");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(snap_wndproc),
        hInstance: hinstance.into(),
        lpszClassName: cls,
        ..Default::default()
    };
    RegisterClassExW(&wc);

    let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        cls,
        w!("TinySnapOverlay"),
        WS_POPUP,
        0,
        0,
        1,
        1,
        None,
        None,
        hinstance,
        None,
    ) else {
        return false;
    };

    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    let no_round = DWMWCP_DONOTROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &no_round as *const _ as *const c_void,
        size_of::<u32>() as u32,
    );
    let no_nc = DWMNCRP_DISABLED;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_NCRENDERING_POLICY,
        &no_nc as *const _ as *const c_void,
        size_of::<u32>() as u32,
    );
    let disable_trans: u32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TRANSITIONS_FORCEDISABLED,
        &disable_trans as *const _ as *const c_void,
        size_of::<u32>() as u32,
    );

    let Ok(d2d) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
    else {
        let _ = DestroyWindow(hwnd);
        return false;
    };
    let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: D2D_SIZE_U {
            width: 1,
            height: 1,
        },
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    let Ok(rt) = d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
        let _ = DestroyWindow(hwnd);
        return false;
    };
    rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

    let (accent, dark) = SNAP_THEME.with(|t| *t.borrow());
    SNAP_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            *b = Some(SnapOverlayState {
                hwnd,
                _d2d: d2d,
                rt,
                dragging_hwnd: None,
                saw_lbutton_down: false,
                active_zone: None,
                visible: false,
                width_px: 1,
                height_px: 1,
                accent,
                dark,
            });
        }
    });
    true
}

fn monitor_work_area_at(pt: POINT) -> Option<RECT> {
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            Some(mi.rcWork)
        } else {
            None
        }
    }
}

unsafe fn hide_overlay_window(st: &mut SnapOverlayState) {
    st.active_zone = None;
    if st.visible {
        st.visible = false;
        let _ = ShowWindow(st.hwnd, SW_HIDE);
    }
}

unsafe fn poll_snap_state() {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return;
    }
    let lbtn_down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;

    enum PollAction {
        None,
        Show(HWND, RECT),
        Hide(HWND),
        Abort(HWND),
    }

    let action = SNAP_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return PollAction::None;
        };
        let Some(st) = b.as_mut() else {
            return PollAction::None;
        };
        let Some(target) = st.dragging_hwnd else {
            hide_overlay_window(st);
            return PollAction::Abort(st.hwnd);
        };
        if !IsWindow(target).as_bool() || !IsWindowVisible(target).as_bool() || IsIconic(target).as_bool() {
            st.dragging_hwnd = None;
            st.saw_lbutton_down = false;
            hide_overlay_window(st);
            return PollAction::Abort(st.hwnd);
        }
        if lbtn_down {
            st.saw_lbutton_down = true;
        } else if st.saw_lbutton_down {
            // Failsafe if EVENT_SYSTEM_MOVESIZEEND was skipped when pointer was released
            st.dragging_hwnd = None;
            st.saw_lbutton_down = false;
            hide_overlay_window(st);
            return PollAction::Abort(st.hwnd);
        }

        let next_zone = monitor_work_area_at(pt).and_then(|work| detect_snap_zone(pt, work));
        if next_zone != st.active_zone {
            st.active_zone = next_zone;
            if let Some((_, rc)) = next_zone {
                let w = (rc.right - rc.left).max(1) as u32;
                let h = (rc.bottom - rc.top).max(1) as u32;
                if w != st.width_px || h != st.height_px {
                    st.width_px = w;
                    st.height_px = h;
                    let _ = st.rt.Resize(&D2D_SIZE_U { width: w, height: h });
                }
                st.visible = true;
                return PollAction::Show(st.hwnd, rc);
            } else if st.visible {
                st.visible = false;
                return PollAction::Hide(st.hwnd);
            }
        }
        PollAction::None
    });

    match action {
        PollAction::Show(ov, rc) => {
            let _ = SetWindowPos(
                ov,
                HWND_TOPMOST,
                rc.left,
                rc.top,
                (rc.right - rc.left).max(1),
                (rc.bottom - rc.top).max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(ov, None, false);
        }
        PollAction::Hide(ov) => {
            let _ = ShowWindow(ov, SW_HIDE);
        }
        PollAction::Abort(ov) => {
            let _ = KillTimer(ov, TIMER_SNAP_POLL);
        }
        PollAction::None => {}
    }
}

pub fn sync_theme(accent: AccentPreset, dark: bool) {
    SNAP_THEME.with(|t| *t.borrow_mut() = (accent, dark));
    SNAP_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.accent = accent;
                st.dark = dark;
                if st.visible {
                    unsafe {
                        let _ = InvalidateRect(st.hwnd, None, false);
                    }
                }
            }
        }
    });
}

pub fn on_move_size_start(hwnd: HWND) {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool()
        {
            return;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (style & WS_THICKFRAME.0) == 0 || (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return;
        }
        if !ensure_overlay() {
            return;
        }
        let lbtn_down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
        let ov = SNAP_STATE.with(|cell| {
            let mut b = cell.borrow_mut();
            let st = b.as_mut()?;
            st.dragging_hwnd = Some(hwnd);
            st.saw_lbutton_down = lbtn_down;
            st.active_zone = None;
            st.visible = false;
            Some(st.hwnd)
        });
        if let Some(ov_hwnd) = ov {
            SetTimer(ov_hwnd, TIMER_SNAP_POLL, SNAP_POLL_MS, None);
        }
    }
}

pub fn on_move_size_end(hwnd: HWND) {
    let mut ov_hwnd: Option<HWND> = None;
    let mut snap_target: Option<(SnapZone, RECT)> = None;

    SNAP_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                ov_hwnd = Some(st.hwnd);
                let zone = st.active_zone.take();
                let matches_drag = st.dragging_hwnd == Some(hwnd);
                st.dragging_hwnd = None;
                st.saw_lbutton_down = false;
                if st.visible {
                    st.visible = false;
                    unsafe {
                        let _ = ShowWindow(st.hwnd, SW_HIDE);
                    }
                }
                if matches_drag {
                    snap_target = zone;
                }
            }
        }
    });

    if let Some(ov) = ov_hwnd {
        unsafe {
            let _ = KillTimer(ov, TIMER_SNAP_POLL);
        }
    }

    if let Some((zone, target_rc)) = snap_target {
        unsafe {
            if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return;
            }
            if zone == SnapZone::TopMaximize {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                return;
            }
            let mut win_rc = RECT::default();
            if GetWindowRect(hwnd, &mut win_rc).is_err() {
                return;
            }
            let mut frame_rc = win_rc;
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut frame_rc as *mut RECT as *mut c_void,
                size_of::<RECT>() as u32,
            );
            let adj = adjust_rect_for_dwm_frame(target_rc, win_rc, frame_rc);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                adj.left,
                adj.top,
                (adj.right - adj.left).max(120),
                (adj.bottom - adj.top).max(120),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn cleanup() {
    let taken = SNAP_STATE.with(|cell| cell.try_borrow_mut().ok().and_then(|mut b| b.take()));
    if let Some(st) = taken {
        unsafe {
            let _ = KillTimer(st.hwnd, TIMER_SNAP_POLL);
            let _ = DestroyWindow(st.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn test_detect_snap_zone_edges_and_corners() {
        let work = rect(0, 0, 1920, 1024);

        assert_eq!(
            detect_snap_zone(POINT { x: 4, y: 500 }, work),
            Some((SnapZone::Left, rect(0, 0, 960, 1024)))
        );
        assert_eq!(
            detect_snap_zone(POINT { x: 1916, y: 500 }, work),
            Some((SnapZone::Right, rect(960, 0, 1920, 1024)))
        );
        assert_eq!(
            detect_snap_zone(POINT { x: 960, y: 5 }, work),
            Some((SnapZone::TopMaximize, work))
        );
        assert_eq!(
            detect_snap_zone(POINT { x: 0, y: 0 }, work),
            Some((SnapZone::TopLeft, rect(0, 0, 960, 512)))
        );
        assert_eq!(
            detect_snap_zone(POINT { x: 0, y: 1020 }, work),
            Some((SnapZone::BottomLeft, rect(0, 512, 960, 1024)))
        );
        assert_eq!(
            detect_snap_zone(POINT { x: 1919, y: 20 }, work),
            Some((SnapZone::TopRight, rect(960, 0, 1920, 512)))
        );
        assert_eq!(
            detect_snap_zone(POINT { x: 1915, y: 1010 }, work),
            Some((SnapZone::BottomRight, rect(960, 512, 1920, 1024)))
        );
        assert_eq!(detect_snap_zone(POINT { x: 500, y: 500 }, work), None);
    }

    #[test]
    fn test_adjust_rect_for_dwm_frame_margins() {
        let target = rect(0, 0, 960, 1024);
        // Typical Windows 11 window has 7px invisible border on left, right, bottom (0 on top)
        let win_rc = rect(100, 100, 900, 700);
        let frame_rc = rect(107, 100, 893, 693);
        let adj = adjust_rect_for_dwm_frame(target, win_rc, frame_rc);
        assert_eq!(adj, rect(-7, 0, 967, 1031));
    }
}
