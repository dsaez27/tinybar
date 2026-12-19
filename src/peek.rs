use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, GetStockObject, BLACK_BRUSH, HBRUSH, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect, IsWindow,
    KillTimer, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_NCACTIVATE,
    WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::system_info::find_desktop_host_hwnd;

const TIMER_PEEK_ANIM: usize = 61;
const TIMER_PEEK_WATCHDOG: usize = 62;
/// Peak desktop thumbnail opacity (~96%): crystal-clear live desktop + icons with a faint glass
/// silhouette of the open windows underneath, matching classic Aero Peek ("Vistazo").
const PEEK_TARGET_OPACITY: f32 = 244.0;
const PEEK_FADE_IN_SPEED: f32 = 18.0;
const PEEK_FADE_OUT_SPEED: f32 = 24.0;
const WATCHDOG_PAD_PX: i32 = 6;

struct PeekState {
    hwnd: HWND,
    bar_hwnd: HWND,
    hthumb: isize,
    dest_w: i32,
    dest_h: i32,
    opacity: f32,
    target_opacity: f32,
    visible: bool,
    fading_out: bool,
    anim_running: bool,
    watchdog_running: bool,
    last_tick: Instant,
    trigger_rect: RECT,
}

thread_local! {
    static PEEK_STATE: RefCell<Option<PeekState>> = const { RefCell::new(None) };
}

fn step_opacity(current: f32, target: f32, dt_secs: f32) -> (f32, bool) {
    let dt = dt_secs.clamp(0.001, 0.05);
    let speed = if target > current {
        PEEK_FADE_IN_SPEED
    } else {
        PEEK_FADE_OUT_SPEED
    };
    let factor = 1.0 - (-dt * speed).exp();
    let next = current + (target - current) * factor;
    if (next - target).abs() < 0.8 {
        (target, false)
    } else {
        (next, true)
    }
}

fn point_in_padded_rect(pt: POINT, rc: RECT, pad: i32) -> bool {
    pt.x >= rc.left - pad
        && pt.x <= rc.right + pad
        && pt.y >= rc.top - pad
        && pt.y <= rc.bottom + pad
}

unsafe fn apply_thumb_opacity(hthumb: isize, w: i32, h: i32, opacity: u8) {
    if hthumb == 0 {
        return;
    }
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION
            | DWM_TNP_OPACITY
            | DWM_TNP_VISIBLE
            | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: RECT {
            left: 0,
            top: 0,
            right: w.max(1),
            bottom: h.max(1),
        },
        opacity,
        fVisible: BOOL(1),
        fSourceClientAreaOnly: BOOL(0),
        ..Default::default()
    };
    let _ = DwmUpdateThumbnailProperties(hthumb, &props);
}

unsafe extern "system" fn peek_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                // With DwmExtendFrameIntoClientArea(-1), black (alpha 0) renders as pure transparent
                // glass so only the hardware-composited DWM desktop thumbnail is visible.
                let brush = GetStockObject(BLACK_BRUSH);
                let _ = FillRect(hdc, &ps.rcPaint, HBRUSH(brush.0));
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_PEEK_ANIM {
                enum AnimAction {
                    None,
                    Update {
                        hthumb: isize,
                        w: i32,
                        h: i32,
                        opacity: u8,
                        stop_timer: bool,
                    },
                    FinishHide {
                        hthumb: isize,
                        stop_watchdog: bool,
                    },
                }

                let action = PEEK_STATE.with(|cell| {
                    let Ok(mut b) = cell.try_borrow_mut() else {
                        return AnimAction::None;
                    };
                    let Some(st) = b.as_mut() else {
                        return AnimAction::None;
                    };
                    let now = Instant::now();
                    let dt = now.duration_since(st.last_tick).as_secs_f32();
                    st.last_tick = now;
                    let (next, still_running) = step_opacity(st.opacity, st.target_opacity, dt);
                    st.opacity = next;
                    if !still_running {
                        st.anim_running = false;
                        if st.fading_out || st.opacity <= 0.5 {
                            st.visible = false;
                            st.fading_out = false;
                            st.opacity = 0.0;
                            let hthumb = st.hthumb;
                            st.hthumb = 0;
                            let stop_watchdog = st.watchdog_running;
                            st.watchdog_running = false;
                            return AnimAction::FinishHide {
                                hthumb,
                                stop_watchdog,
                            };
                        }
                    }
                    AnimAction::Update {
                        hthumb: st.hthumb,
                        w: st.dest_w,
                        h: st.dest_h,
                        opacity: st.opacity.round().clamp(0.0, 255.0) as u8,
                        stop_timer: !still_running,
                    }
                });

                match action {
                    AnimAction::None => {}
                    AnimAction::Update {
                        hthumb,
                        w,
                        h,
                        opacity,
                        stop_timer,
                    } => {
                        apply_thumb_opacity(hthumb, w, h, opacity);
                        if stop_timer {
                            let _ = KillTimer(hwnd, TIMER_PEEK_ANIM);
                        }
                    }
                    AnimAction::FinishHide {
                        hthumb,
                        stop_watchdog,
                    } => {
                        let _ = KillTimer(hwnd, TIMER_PEEK_ANIM);
                        if stop_watchdog {
                            let _ = KillTimer(hwnd, TIMER_PEEK_WATCHDOG);
                        }
                        if hthumb != 0 {
                            let _ = DwmUnregisterThumbnail(hthumb);
                        }
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_PEEK_WATCHDOG {
                let mut cur = POINT::default();
                let cursor_left = if GetCursorPos(&mut cur).is_ok() {
                    PEEK_STATE.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|b| {
                                b.as_ref().map(|st| {
                                    st.visible
                                        && !st.fading_out
                                        && !point_in_padded_rect(
                                            cur,
                                            st.trigger_rect,
                                            WATCHDOG_PAD_PX,
                                        )
                                })
                            })
                            .unwrap_or(false)
                    })
                } else {
                    false
                };
                if cursor_left {
                    end();
                }
                return LRESULT(0);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_peek_window() -> Option<HWND> {
    if let Some(h) = PEEK_STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|st| st.hwnd))
    }) {
        if unsafe { IsWindow(h).as_bool() } {
            return Some(h);
        }
    }

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyPeekWindowClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(peek_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class_name,
            w!("TinyPeek"),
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
            return None;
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

        let stored = PEEK_STATE.with(|cell| {
            if let Ok(mut b) = cell.try_borrow_mut() {
                *b = Some(PeekState {
                    hwnd,
                    bar_hwnd: HWND::default(),
                    hthumb: 0,
                    dest_w: 1,
                    dest_h: 1,
                    opacity: 0.0,
                    target_opacity: 0.0,
                    visible: false,
                    fading_out: false,
                    anim_running: false,
                    watchdog_running: false,
                    last_tick: Instant::now(),
                    trigger_rect: RECT::default(),
                });
                true
            } else {
                false
            }
        });
        if !stored {
            let _ = DestroyWindow(hwnd);
            return None;
        }
        Some(hwnd)
    }
}

/// Begins a smooth hardware-accelerated Aero Peek ("Vistazo") preview of the live desktop.
/// Places the click-through desktop preview directly beneath `bar_hwnd` so TinyBar stays visible
/// and interactive on top without minimizing or unfocusing any open windows.
pub fn begin(bar_hwnd: HWND, trigger_rect: RECT) {
    let Some(desktop_host) = find_desktop_host_hwnd() else {
        return;
    };
    let mut desk_rc = RECT::default();
    if unsafe { GetWindowRect(desktop_host, &mut desk_rc) }.is_err() {
        return;
    }
    let w = (desk_rc.right - desk_rc.left).max(1);
    let h = (desk_rc.bottom - desk_rc.top).max(1);

    let Some(hwnd) = ensure_peek_window() else {
        return;
    };

    // Release borrow before any Win32/DWM call (Invariant 1).
    let (existing_thumb, was_visible, start_anim, start_watchdog) = PEEK_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return (0isize, false, false, false);
        };
        let Some(st) = b.as_mut() else {
            return (0isize, false, false, false);
        };
        st.bar_hwnd = bar_hwnd;
        st.dest_w = w;
        st.dest_h = h;
        st.trigger_rect = trigger_rect;
        st.target_opacity = PEEK_TARGET_OPACITY;
        st.fading_out = false;
        let was_vis = st.visible;
        st.visible = true;
        let need_anim = !st.anim_running;
        st.anim_running = true;
        st.last_tick = Instant::now();
        let need_wd = !st.watchdog_running;
        st.watchdog_running = true;
        (st.hthumb, was_vis, need_anim, need_wd)
    });

    unsafe {
        let hthumb = if existing_thumb != 0 {
            existing_thumb
        } else {
            match DwmRegisterThumbnail(hwnd, desktop_host) {
                Ok(t) if t != 0 => {
                    PEEK_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.hthumb = t;
                            }
                        }
                    });
                    t
                }
                _ => {
                    cancel_immediate();
                    return;
                }
            }
        };

        let init_opacity = PEEK_STATE.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|b| b.as_ref().map(|st| st.opacity.round().clamp(0.0, 255.0) as u8))
                .unwrap_or(0)
        });
        apply_thumb_opacity(hthumb, w, h, init_opacity);

        let flags = if was_visible {
            SWP_NOACTIVATE
        } else {
            SWP_NOACTIVATE | SWP_SHOWWINDOW
        };
        // Insert immediately behind TinyBar so the taskbar stays crisp & clickable above Peek.
        let _ = SetWindowPos(hwnd, bar_hwnd, desk_rc.left, desk_rc.top, w, h, flags);

        if start_anim {
            SetTimer(hwnd, TIMER_PEEK_ANIM, 8, None);
        }
        if start_watchdog {
            SetTimer(hwnd, TIMER_PEEK_WATCHDOG, 140, None);
        }
    }
}

/// Smoothly fades out Aero Peek and releases the DWM thumbnail once hidden.
pub fn end() {
    let cmd = PEEK_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        if !st.visible || st.fading_out {
            return None;
        }
        st.fading_out = true;
        st.target_opacity = 0.0;
        let start_anim = !st.anim_running;
        st.anim_running = true;
        st.last_tick = Instant::now();
        let stop_watchdog = st.watchdog_running;
        st.watchdog_running = false;
        Some((st.hwnd, start_anim, stop_watchdog))
    });

    if let Some((hwnd, start_anim, stop_watchdog)) = cmd {
        unsafe {
            if stop_watchdog {
                let _ = KillTimer(hwnd, TIMER_PEEK_WATCHDOG);
            }
            if start_anim {
                SetTimer(hwnd, TIMER_PEEK_ANIM, 8, None);
            }
        }
    }
}

/// Immediately hides Aero Peek and unregisters its DWM thumbnail (used on click, menu, or exit).
pub fn cancel_immediate() {
    let cmd = PEEK_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        if !st.visible && st.hthumb == 0 && !st.anim_running && !st.watchdog_running {
            return None;
        }
        st.visible = false;
        st.fading_out = false;
        st.opacity = 0.0;
        st.target_opacity = 0.0;
        let stop_anim = st.anim_running;
        st.anim_running = false;
        let stop_watchdog = st.watchdog_running;
        st.watchdog_running = false;
        let hthumb = st.hthumb;
        st.hthumb = 0;
        Some((st.hwnd, hthumb, stop_anim, stop_watchdog))
    });

    if let Some((hwnd, hthumb, stop_anim, stop_watchdog)) = cmd {
        unsafe {
            if stop_anim {
                let _ = KillTimer(hwnd, TIMER_PEEK_ANIM);
            }
            if stop_watchdog {
                let _ = KillTimer(hwnd, TIMER_PEEK_WATCHDOG);
            }
            if hthumb != 0 {
                let _ = DwmUnregisterThumbnail(hthumb);
            }
            if IsWindow(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

/// Keeps the Peek overlay cleanly directly beneath `bar_hwnd` if TinyBar re-asserts topmost.
pub fn keep_below(bar_hwnd: HWND) {
    let hwnd_opt = PEEK_STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().filter(|st| st.visible).map(|st| st.hwnd))
    });
    if let Some(hwnd) = hwnd_opt {
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let _ = SetWindowPos(
                    hwnd,
                    bar_hwnd,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_peek_opacity_converges_in_and_out() {
        let mut op = 0.0_f32;
        let mut running = true;
        for _ in 0..45 {
            let (next, r) = step_opacity(op, PEEK_TARGET_OPACITY, 0.016);
            op = next;
            running = r;
            if !running {
                break;
            }
        }
        assert!(!running);
        assert!((op - PEEK_TARGET_OPACITY).abs() < 0.01);

        let mut running_out = true;
        for _ in 0..40 {
            let (next, r) = step_opacity(op, 0.0, 0.016);
            op = next;
            running_out = r;
            if !running_out {
                break;
            }
        }
        assert!(!running_out);
        assert!(op <= 0.01);
    }

    #[test]
    fn test_watchdog_rect_padding() {
        let rc = RECT {
            left: 1890,
            top: 1020,
            right: 1910,
            bottom: 1070,
        };
        assert!(point_in_padded_rect(POINT { x: 1900, y: 1045 }, rc, 6));
        assert!(point_in_padded_rect(POINT { x: 1884, y: 1020 }, rc, 6));
        assert!(!point_in_padded_rect(POINT { x: 1880, y: 1045 }, rc, 6));
    }
}
