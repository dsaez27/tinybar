use std::cell::RefCell;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, IsWindowVisible,
    RegisterClassExW, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, SM_CXSCREEN,
    SM_CYSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_PAINT, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode};
use crate::theme::palette;

const TIP_H_DIP: f32 = 25.0;

struct TooltipState {
    hwnd: HWND,
    dpi: f32,
    material: BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
    _d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    text_fmt: IDWriteTextFormat,
    text: String,
    dip_w: f32,
}

thread_local! {
    static TIP_STATE: RefCell<Option<TooltipState>> = const { RefCell::new(None) };
}

impl TooltipState {
    fn paint(&mut self) {
        let dark = self.dark;
        let w = self.dip_w;
        let h = TIP_H_DIP;
        let pal = palette(AccentPreset::Monochrome, dark, self.glass_opacity);
        unsafe {
            self.rt.BeginDraw();
            match self.material {
                BackdropMaterial::Solid => {
                    self.rt.Clear(Some(&pal.solid_bg));
                }
                BackdropMaterial::Acrylic => {
                    self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
                }
                BackdropMaterial::Mica | BackdropMaterial::MicaAlt => {
                    self.rt.Clear(Some(&pal.glass_tint));
                }
            }

            let border_col = if dark {
                rgba(1.0, 1.0, 1.0, 0.12)
            } else {
                rgba(0.0, 0.0, 0.0, 0.10)
            };
            if let Ok(border_brush) = self.rt.CreateSolidColorBrush(&border_col, None) {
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
                self.rt.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
            }

            let fg = if dark {
                rgba(0.96, 0.97, 0.99, 1.0)
            } else {
                rgba(0.10, 0.11, 0.13, 1.0)
            };
            if let Ok(brush) = self.rt.CreateSolidColorBrush(&fg, None) {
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
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            let _ = self.rt.EndDraw(None, None);
        }
    }
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

unsafe extern "system" fn tip_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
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
        backdrop::apply_backdrop(hwnd, material, BarMode::Edge, dark, glass_opacity);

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
            return;
        };
        let _ = text_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = text_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = text_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        TIP_STATE.with(|cell| {
            *cell.borrow_mut() = Some(TooltipState {
                hwnd,
                dpi,
                material,
                glass_opacity,
                dark,
                _d2d: d2d,
                _dwrite: dwrite,
                rt,
                text_fmt,
                text: String::new(),
                dip_w: 100.0,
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
            let dpi = (GetDpiForWindow(st.hwnd) as f32).max(96.0);
            let scale = dpi / 96.0;

            let clean: String = if text.chars().count() > 28 {
                format!("{}…", text.chars().take(27).collect::<String>())
            } else {
                text.to_string()
            };
            let char_count = clean.chars().count();
            let dip_w = (char_count as f32 * 6.8 + 22.0).clamp(52.0, 230.0);
            let px_w = (dip_w * scale).round() as i32;
            let px_h = (TIP_H_DIP * scale).round() as i32;

            let theme_changed =
                st.material != material || st.dark != dark || st.glass_opacity != glass_opacity;
            st.dpi = dpi;
            st.dip_w = dip_w;
            st.text = clean;
            st.material = material;
            st.glass_opacity = glass_opacity;
            st.dark = dark;

            if theme_changed {
                backdrop::apply_backdrop(st.hwnd, material, BarMode::Edge, dark, glass_opacity);
            }

            st.rt.SetDpi(dpi, dpi);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w as u32,
                height: px_h as u32,
            });

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let gap = (8.0 * scale).round() as i32;
            let x = (anchor_x_px - px_w / 2).clamp(8, (screen_w - px_w - 8).max(8));
            let y = (bar_top_y_px - px_h - gap).clamp(8, (screen_h - px_h - 8).max(8));

            Some((st.hwnd, x, y, px_w, px_h))
        }
    });

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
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

pub fn hide() {
    TIP_STATE.with(|cell| {
        if let Some(st) = cell.borrow().as_ref() {
            unsafe {
                if IsWindowVisible(st.hwnd).as_bool() {
                    let _ = ShowWindow(st.hwnd, SW_HIDE);
                }
            }
        }
    });
}
