use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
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
    DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmRegisterThumbnail,
    DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMNCRP_DISABLED,
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_NCRENDERING_POLICY,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, GetStockObject, InvalidateRect, ValidateRect, BLACK_BRUSH,
    HBRUSH, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GetClassNameW, GetCursorPos,
    GetWindowLongW, GetWindowRect, IsIconic, IsWindow, IsWindowVisible, KillTimer,
    RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_NCACTIVATE,
    WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::system_info::find_desktop_host_hwnd;
use crate::theme::rgba;

const TIMER_PEEK_ANIM: usize = 61;
const TIMER_PEEK_WATCHDOG: usize = 62;
/// 100% live desktop + icons visibility (255), paired with subtle translucent glass window outlines.
const PEEK_TARGET_OPACITY: f32 = 255.0;
const PEEK_FADE_IN_SPEED: f32 = 18.0;
const PEEK_FADE_OUT_SPEED: f32 = 24.0;
const WATCHDOG_PAD_PX: i32 = 6;

struct PeekState {
    hwnd: HWND,
    glass_hwnd: HWND,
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
    glass_rects: Vec<RECT>,
    _d2d: Option<ID2D1Factory>,
    glass_rt: Option<ID2D1HwndRenderTarget>,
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

unsafe fn collect_window_glass_rects(desk_rc: RECT, bar_hwnd: HWND, peek_hwnd: HWND, glass_hwnd: HWND) -> Vec<RECT> {
    struct Ctx {
        desk_rc: RECT,
        bar_hwnd: HWND,
        peek_hwnd: HWND,
        glass_hwnd: HWND,
        rects: Vec<RECT>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if hwnd == ctx.bar_hwnd
            || hwnd == ctx.peek_hwnd
            || hwnd == ctx.glass_hwnd
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return BOOL(1);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0)) != 0 {
            return BOOL(1);
        }
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        let mut cls_buf = [0u16; 64];
        let clen = GetClassNameW(hwnd, &mut cls_buf);
        if clen > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..clen as usize]);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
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
                    | "TinyTooltipClass"
            ) {
                return BOOL(1);
            }
        }
        let mut rc = RECT::default();
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rc as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        );
        if hr.is_err() && GetWindowRect(hwnd, &mut rc).is_err() {
            return BOOL(1);
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w < 60 || h < 60 {
            return BOOL(1);
        }
        // Clip to desktop bounds so outlines stay clean
        let clipped = RECT {
            left: (rc.left - ctx.desk_rc.left).max(0),
            top: (rc.top - ctx.desk_rc.top).max(0),
            right: (rc.right - ctx.desk_rc.left).min(ctx.desk_rc.right - ctx.desk_rc.left),
            bottom: (rc.bottom - ctx.desk_rc.top).min(ctx.desk_rc.bottom - ctx.desk_rc.top),
        };
        if clipped.right > clipped.left + 8 && clipped.bottom > clipped.top + 8 {
            ctx.rects.push(clipped);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        desk_rc,
        bar_hwnd,
        peek_hwnd,
        glass_hwnd,
        rects: Vec::with_capacity(8),
    };
    let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx as isize));
    ctx.rects
}

unsafe fn paint_glass_overlay(st: &mut PeekState) {
    let Some(ref rt) = st.glass_rt else {
        return;
    };
    let alpha_mul = (st.opacity / PEEK_TARGET_OPACITY).clamp(0.0, 1.0);
    rt.BeginDraw();
    rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
    if alpha_mul > 0.02 && !st.glass_rects.is_empty() {
        let fill_col = rgba(0.92, 0.96, 1.0, 0.055 * alpha_mul);
        let rim_col = rgba(1.0, 1.0, 1.0, 0.50 * alpha_mul);
        let shadow_col = rgba(0.0, 0.0, 0.0, 0.22 * alpha_mul);
        if let (Ok(fill_b), Ok(rim_b), Ok(shadow_b)) = (
            rt.CreateSolidColorBrush(&fill_col, None),
            rt.CreateSolidColorBrush(&rim_col, None),
            rt.CreateSolidColorBrush(&shadow_col, None),
        ) {
            // Draw back-to-front so foreground window silhouette sits on top cleanly
            for rc in st.glass_rects.iter().rev() {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: rc.left as f32 + 0.5,
                        top: rc.top as f32 + 0.5,
                        right: rc.right as f32 - 0.5,
                        bottom: rc.bottom as f32 - 0.5,
                    },
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                rt.FillRoundedRectangle(&rr, &fill_b);
                let outer_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: rc.left as f32 - 0.5,
                        top: rc.top as f32 - 0.5,
                        right: rc.right as f32 + 0.5,
                        bottom: rc.bottom as f32 + 0.5,
                    },
                    radiusX: 8.5,
                    radiusY: 8.5,
                };
                rt.DrawRoundedRectangle(&outer_rr, &shadow_b, 1.0, None);
                rt.DrawRoundedRectangle(&rr, &rim_b, 1.25, None);
            }
        }
    }
    let _ = rt.EndDraw(None, None);
}

unsafe extern "system" fn peek_glass_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            PEEK_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        paint_glass_overlay(st);
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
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
                        glass_hwnd: HWND,
                    },
                    FinishHide {
                        hthumb: isize,
                        glass_hwnd: HWND,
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
                                glass_hwnd: st.glass_hwnd,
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
                        glass_hwnd: st.glass_hwnd,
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
                        glass_hwnd,
                    } => {
                        apply_thumb_opacity(hthumb, w, h, opacity);
                        if !glass_hwnd.is_invalid() {
                            let _ = InvalidateRect(glass_hwnd, None, false);
                        }
                        if stop_timer {
                            let _ = KillTimer(hwnd, TIMER_PEEK_ANIM);
                        }
                    }
                    AnimAction::FinishHide {
                        hthumb,
                        glass_hwnd,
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
                        if !glass_hwnd.is_invalid() {
                            let _ = ShowWindow(glass_hwnd, SW_HIDE);
                        }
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

        let glass_cls = w!("TinyPeekGlassClass");
        let gwc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(peek_glass_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: glass_cls,
            ..Default::default()
        };
        RegisterClassExW(&gwc);
        let glass_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            glass_cls,
            w!("TinyPeekGlass"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();
        let mut d2d_opt: Option<ID2D1Factory> = None;
        let mut glass_rt_opt: Option<ID2D1HwndRenderTarget> = None;
        if !glass_hwnd.is_invalid() {
            let _ = DwmExtendFrameIntoClientArea(glass_hwnd, &margins);
            let _ = DwmSetWindowAttribute(
                glass_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &no_round as *const _ as *const c_void,
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                glass_hwnd,
                DWMWA_NCRENDERING_POLICY,
                &no_nc as *const _ as *const c_void,
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                glass_hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &disable_trans as *const _ as *const c_void,
                size_of::<u32>() as u32,
            );
            if let Ok(d2d) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) {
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
                    hwnd: glass_hwnd,
                    pixelSize: D2D_SIZE_U {
                        width: 1,
                        height: 1,
                    },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                if let Ok(rt) = d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) {
                    rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    glass_rt_opt = Some(rt);
                    d2d_opt = Some(d2d);
                }
            }
        }

        let stored = PEEK_STATE.with(|cell| {
            if let Ok(mut b) = cell.try_borrow_mut() {
                *b = Some(PeekState {
                    hwnd,
                    glass_hwnd,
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
                    glass_rects: Vec::new(),
                    _d2d: d2d_opt,
                    glass_rt: glass_rt_opt,
                });
                true
            } else {
                false
            }
        });
        if !stored {
            if !glass_hwnd.is_invalid() {
                let _ = DestroyWindow(glass_hwnd);
            }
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

    let glass_hwnd = PEEK_STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|st| st.glass_hwnd))
            .unwrap_or_default()
    });
    let glass_rects = unsafe { collect_window_glass_rects(desk_rc, bar_hwnd, hwnd, glass_hwnd) };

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
        st.glass_rects = glass_rects;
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
        if let Some(ref rt) = st.glass_rt {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U {
                    width: w as u32,
                    height: h as u32,
                });
            }
        }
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
        // Insert glass outlines immediately behind TinyBar, and 100% desktop thumbnail behind glass.
        if !glass_hwnd.is_invalid() {
            let _ = SetWindowPos(glass_hwnd, bar_hwnd, desk_rc.left, desk_rc.top, w, h, flags);
            let _ = SetWindowPos(hwnd, glass_hwnd, desk_rc.left, desk_rc.top, w, h, flags);
            let _ = InvalidateRect(glass_hwnd, None, false);
        } else {
            let _ = SetWindowPos(hwnd, bar_hwnd, desk_rc.left, desk_rc.top, w, h, flags);
        }

        if start_anim {
            SetTimer(hwnd, TIMER_PEEK_ANIM, 16, None);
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
                SetTimer(hwnd, TIMER_PEEK_ANIM, 16, None);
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
        Some((st.hwnd, st.glass_hwnd, hthumb, stop_anim, stop_watchdog))
    });

    if let Some((hwnd, glass_hwnd, hthumb, stop_anim, stop_watchdog)) = cmd {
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
            if !glass_hwnd.is_invalid() && IsWindow(glass_hwnd).as_bool() {
                let _ = ShowWindow(glass_hwnd, SW_HIDE);
            }
        }
    }
}

/// Keeps the Peek overlay cleanly directly beneath `bar_hwnd` if TinyBar re-asserts topmost.
pub fn keep_below(bar_hwnd: HWND) {
    let pair = PEEK_STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().filter(|st| st.visible).map(|st| (st.hwnd, st.glass_hwnd)))
    });
    if let Some((hwnd, glass_hwnd)) = pair {
        unsafe {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            if !glass_hwnd.is_invalid() && IsWindow(glass_hwnd).as_bool() {
                let _ = SetWindowPos(glass_hwnd, bar_hwnd, 0, 0, 0, 0, flags);
                if IsWindow(hwnd).as_bool() {
                    let _ = SetWindowPos(hwnd, glass_hwnd, 0, 0, 0, 0, flags);
                }
            } else if IsWindow(hwnd).as_bool() {
                let _ = SetWindowPos(hwnd, bar_hwnd, 0, 0, 0, 0, flags);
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
