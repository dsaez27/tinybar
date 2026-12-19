use std::cell::RefCell;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_METRICS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetSystemMetrics, GetWindowRect,
    IsWindowVisible, KillTimer, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode, BlurLevel};
use crate::theme::{apply_ellipsis_trimming, palette, rgba};

const TIP_H_DIP: f32 = 25.0;
const TIMER_TIP_HIDE: usize = 1;
/// Short grace period before hiding so crossing item edges/gaps never flickers the pill.
const TIP_HIDE_GRACE_MS: u32 = 140;
/// While the pointer rests on the pill itself, re-check instead of hiding.
const TIP_HIDE_POLL_MS: u32 = 80;

fn cursor_inside_tooltip(hwnd: HWND) -> bool {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        pt.x >= rc.left && pt.x <= rc.right && pt.y >= rc.top && pt.y <= rc.bottom
    }
}

struct TooltipState {
    hwnd: HWND,
    dpi: f32,
    material: BackdropMaterial,
    blur_level: BlurLevel,
    glass_opacity: u8,
    dark: bool,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    text_fmt: IDWriteTextFormat,
    border_brush: ID2D1SolidColorBrush,
    fg_brush: ID2D1SolidColorBrush,
    text: String,
    dip_w: f32,
    px_w: u32,
    px_h: u32,
}

thread_local! {
    static TIP_STATE: RefCell<Option<TooltipState>> = const { RefCell::new(None) };
}

impl TooltipState {
    fn recreate_target(&mut self) {
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U {
                    width: self.px_w.max(1),
                    height: self.px_h.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let Ok(rt) = self.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
                return;
            };
            rt.SetDpi(self.dpi, self.dpi);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let zero = rgba(0.0, 0.0, 0.0, 0.0);
            if let (Ok(border_brush), Ok(fg_brush)) = (
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
            ) {
                self.rt = rt;
                self.border_brush = border_brush;
                self.fg_brush = fg_brush;
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    fn paint(&mut self) {
        let dark = self.dark;
        let w = self.dip_w;
        let h = TIP_H_DIP;
        let (eff_mat, eff_op) = backdrop::popup_backdrop_params(self.material, self.glass_opacity);
        let pal = palette(AccentPreset::Monochrome, dark, eff_op);
        unsafe {
            self.rt.BeginDraw();
            if eff_mat == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(eff_mat) {
                self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
            }

            self.border_brush.SetColor(&pal.border);
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: 5.0,
                radiusY: 5.0,
            };
            self.rt
                .DrawRoundedRectangle(&rr, &self.border_brush, 1.0, None);

            self.fg_brush.SetColor(&pal.fg);
            let wide: Vec<u16> = self.text.encode_utf16().collect();
            let rect = D2D_RECT_F {
                left: 8.0,
                top: 0.0,
                right: w - 8.0,
                bottom: h,
            };
            self.rt.DrawText(
                &wide,
                &self.text_fmt,
                &rect,
                &self.fg_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }
}

const WM_MOUSEACTIVATE: u32 = 0x0021;
const MA_NOACTIVATE: isize = 3;

unsafe extern "system" fn tip_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE),
        WM_TIMER => {
            if wparam.0 == TIMER_TIP_HIDE {
                let _ = KillTimer(hwnd, TIMER_TIP_HIDE);
                if cursor_inside_tooltip(hwnd) {
                    let _ = SetTimer(hwnd, TIMER_TIP_HIDE, TIP_HIDE_POLL_MS, None);
                } else {
                    hide();
                }
                return LRESULT(0);
            }
        }
        WM_PAINT => {
            TIP_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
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

fn ensure_init(material: BackdropMaterial, glass_opacity: u8, dark: bool) {
    if TIP_STATE.with(|c| c.borrow().is_some()) {
        return;
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyTooltipClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tip_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class_name,
            w!("TinyTip"),
            WS_POPUP,
            0,
            0,
            100,
            28,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        // Use Edge (DWMWCP_ROUNDSMALL) on tiny tooltips for minimal DWM drop shadow
        backdrop::apply_popup_backdrop(hwnd, material, BarMode::Edge, dark, glass_opacity);

        let Ok(d2d): windows::core::Result<ID2D1Factory> =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
        else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let Ok(dwrite): windows::core::Result<IDWriteFactory> =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
        else {
            let _ = DestroyWindow(hwnd);
            return;
        };

        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: 100,
                height: 28,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let Ok(rt) = d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        rt.SetDpi(dpi, dpi);
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        let Ok(text_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = text_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = text_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis_trimming(&dwrite, &text_fmt);

        let zero = rgba(0.0, 0.0, 0.0, 0.0);
        let (Ok(border_brush), Ok(fg_brush)) = (
            rt.CreateSolidColorBrush(&zero, None),
            rt.CreateSolidColorBrush(&zero, None),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };

        TIP_STATE.with(|cell| {
            *cell.borrow_mut() = Some(TooltipState {
                hwnd,
                dpi,
                material,
                blur_level: backdrop::current_blur_level(),
                glass_opacity,
                dark,
                d2d,
                dwrite,
                rt,
                text_fmt,
                border_brush,
                fg_brush,
                text: String::new(),
                dip_w: 100.0,
                px_w: 100,
                px_h: 28,
            });
        });
    }
}

/// Shows a crisp glass tooltip pill centered above `(anchor_x_px, bar_top_y_px)`.
pub fn show(
    text: &str,
    anchor_x_px: i32,
    bar_top_y_px: i32,
    material: BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
) {
    if text.trim().is_empty() {
        hide();
        return;
    }
    ensure_init(material, glass_opacity, dark);

    let show_params: Option<(HWND, i32, i32, i32, i32)> = TIP_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        unsafe {
            let dpi = crate::taskbar_native::monitor_dpi_at(anchor_x_px, bar_top_y_px);
            let scale = dpi / 96.0;

            let clean = text.trim().to_string();
            let wide: Vec<u16> = clean.encode_utf16().collect();
            let measured_w = st
                .dwrite
                .CreateTextLayout(&wide, &st.text_fmt, 240.0, TIP_H_DIP)
                .ok()
                .and_then(|layout| {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut m).ok().map(|_| m.widthIncludingTrailingWhitespace)
                })
                .unwrap_or_else(|| clean.chars().count() as f32 * 6.8);
            let dip_w = (measured_w.ceil() + 20.0).clamp(52.0, 260.0);
            let px_w = (dip_w * scale).round() as i32;
            let px_h = (TIP_H_DIP * scale).round() as i32;

            let cur_blur = backdrop::current_blur_level();
            let theme_changed = st.material != material
                || st.blur_level != cur_blur
                || st.dark != dark
                || st.glass_opacity != glass_opacity;
            st.dpi = dpi;
            st.dip_w = dip_w;
            st.px_w = px_w.max(1) as u32;
            st.px_h = px_h.max(1) as u32;
            st.text = clean;
            st.material = material;
            st.blur_level = cur_blur;
            st.glass_opacity = glass_opacity;
            st.dark = dark;

            if theme_changed {
                backdrop::apply_popup_backdrop(st.hwnd, material, BarMode::Edge, dark, glass_opacity);
            }

            st.rt.SetDpi(dpi, dpi);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w as u32,
                height: px_h as u32,
            });

            let mon = MonitorFromPoint(
                POINT {
                    x: anchor_x_px,
                    y: bar_top_y_px,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let (ml, mt, mr, mb) = if !mon.0.is_null() && GetMonitorInfoW(mon, &mut mi).as_bool() {
                (
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right,
                    mi.rcMonitor.bottom,
                )
            } else {
                (
                    0,
                    0,
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                )
            };
            let gap = (8.0 * scale).round() as i32;
            let margin = (8.0 * scale).round() as i32;
            let x = (anchor_x_px - px_w / 2).clamp(ml + margin, (mr - px_w - margin).max(ml + margin));
            let y = (bar_top_y_px - px_h - gap).clamp(mt + margin, (mb - px_h - margin).max(mt + margin));

            Some((st.hwnd, x, y, px_w, px_h))
        }
    });

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            // Cancel any pending hide from a previous hover so the pill stays up.
            let _ = KillTimer(hwnd, TIMER_TIP_HIDE);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                px_w,
                px_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// Schedules hiding after a short grace period. A subsequent `show` cancels it.
///
/// Used when the pointer leaves an icon or the bar edge so grazing a gap/padding or moving
/// toward the tooltip doesn't dismiss it instantly.
pub fn hide_soon() {
    let mut timer_hwnd: Option<HWND> = None;
    TIP_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                unsafe {
                    if IsWindowVisible(st.hwnd).as_bool() {
                        timer_hwnd = Some(st.hwnd);
                    }
                }
            }
        }
    });
    if let Some(h) = timer_hwnd {
        unsafe {
            let _ = SetTimer(h, TIMER_TIP_HIDE, TIP_HIDE_GRACE_MS, None);
        }
    }
}

pub fn hide() {
    let mut tip_hwnd: Option<HWND> = None;
    TIP_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                tip_hwnd = Some(st.hwnd);
            }
        }
    });
    if let Some(h) = tip_hwnd {
        unsafe {
            let _ = KillTimer(h, TIMER_TIP_HIDE);
            if IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}
