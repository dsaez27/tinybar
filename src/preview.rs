use std::cell::RefCell;
use std::mem::size_of;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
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
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, RegisterClassExW, SetTimer, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, WM_CAPTURECHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_NCACTIVATE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode};
use crate::taskbar_native;
use crate::theme::{apply_ellipsis_trimming, palette, rgba};

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_PREVIEW_LEAVE: usize = 21;
const TIMER_PREVIEW_ANIM: usize = 22;
const HEADER_H: f32 = 26.0;
const PAD: f32 = 8.0;
const CARD_GAP: f32 = 8.0;
const MAX_CARDS: usize = 4;
const MAX_THUMB_W: f32 = 216.0;
const MAX_THUMB_H: f32 = 126.0;

fn hit_close_forgiving(rect: D2D_RECT_F, dx: f32, dy: f32, pad: f32) -> bool {
    dx >= rect.left - pad
        && dx <= rect.right + pad
        && dy >= rect.top - pad
        && dy <= rect.bottom + pad
}

struct PreviewCard {
    target_hwnd: HWND,
    title: String,
    hthumb: isize,
    rect: D2D_RECT_F,
    close_rect: D2D_RECT_F,
}

struct PreviewState {
    hwnd: HWND,
    dpi: f32,
    material: BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
    cards: Vec<PreviewCard>,
    dip_w: f32,
    dip_h: f32,
    hovered_card: Option<usize>,
    hovered_close: Option<usize>,
    pressed_card: Option<usize>,
    pressed_close: Option<usize>,
    tracking_mouse: bool,
    anim_start: Instant,
    target_x: i32,
    target_y: i32,
    slide_px: i32,
    px_w: u32,
    px_h: u32,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    title_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
}

thread_local! {
    static PREVIEW_STATE: RefCell<Option<PreviewState>> = const { RefCell::new(None) };
}

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    rt.DrawText(
        &wide,
        fmt,
        &rect,
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

impl PreviewState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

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
            if let Ok(rt) = self.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) {
                rt.SetDpi(self.dpi, self.dpi);
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                self.rt = rt;
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    fn unregister_all_thumbs(&mut self) {
        for card in self.cards.drain(..) {
            if card.hthumb != 0 {
                unsafe {
                    let _ = DwmUnregisterThumbnail(card.hthumb);
                }
            }
        }
    }

    fn hit_test(&self, dx: f32, dy: f32) -> (Option<usize>, Option<usize>) {
        for (i, c) in self.cards.iter().enumerate() {
            if dx >= c.rect.left && dx <= c.rect.right && dy >= c.rect.top && dy <= c.rect.bottom {
                let cr = c.close_rect;
                let on_close =
                    dx >= cr.left && dx <= cr.right && dy >= cr.top && dy <= cr.bottom;
                return (Some(i), if on_close { Some(i) } else { None });
            }
        }
        (None, None)
    }

    fn paint(&mut self) {
        let (eff_mat, eff_op) = backdrop::popup_backdrop_params(self.material, self.glass_opacity);
        let pal = palette(AccentPreset::Monochrome, self.dark, eff_op);
        let w = self.dip_w;
        let h = self.dip_h;

        unsafe {
            self.rt.BeginDraw();
            if eff_mat == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(eff_mat) {
                self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
            }

            let Ok(fg_b) = self.rt.CreateSolidColorBrush(&pal.fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(hover_b) = self.rt.CreateSolidColorBrush(&pal.hover_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(border_b) = self.rt.CreateSolidColorBrush(&pal.border, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let (close_rest_bg, _) = close_pill_colors(&pal, false);
            let (close_hot_bg, close_hot_fg) = close_pill_colors(&pal, true);
            let Ok(close_rest_b) = self.rt.CreateSolidColorBrush(&close_rest_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(close_hot_b) = self.rt.CreateSolidColorBrush(&close_hot_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(close_hot_fg_b) = self.rt.CreateSolidColorBrush(&close_hot_fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            let outer = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: 9.0,
                radiusY: 9.0,
            };
            self.rt.DrawRoundedRectangle(&outer, &border_b, 1.0, None);

            for (i, card) in self.cards.iter().enumerate() {
                if self.hovered_card == Some(i) {
                    let card_rr = D2D1_ROUNDED_RECT {
                        rect: card.rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&card_rr, &hover_b);
                    if self.cards.len() > 1 {
                        self.rt.DrawRoundedRectangle(&card_rr, &border_b, 1.0, None);
                    }
                }

                draw_text(
                    &self.rt,
                    &self.title_fmt,
                    &card.title,
                    D2D_RECT_F {
                        left: card.rect.left + 6.0,
                        top: card.rect.top + 2.0,
                        right: card.close_rect.left - 4.0,
                        bottom: card.rect.top + HEADER_H,
                    },
                    &fg_b,
                );

                let close_hot =
                    self.hovered_close == Some(i) || self.pressed_close == Some(i);
                let rr = D2D1_ROUNDED_RECT {
                    rect: card.close_rect,
                    radiusX: 12.0,
                    radiusY: 12.0,
                };
                self.rt.FillRoundedRectangle(
                    &rr,
                    if close_hot {
                        &close_hot_b
                    } else {
                        &close_rest_b
                    },
                );
                draw_text(
                    &self.rt,
                    &self.icon_fmt,
                    "\u{E8BB}",
                    card.close_rect,
                    if close_hot { &close_hot_fg_b } else { &fg_b },
                );
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }
}

unsafe extern "system" fn preview_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        0x0021 => return LRESULT(3), // WM_MOUSEACTIVATE => MA_NOACTIVATE
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            PREVIEW_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_PREVIEW_LEAVE {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_LEAVE);
                if !is_cursor_inside() {
                    hide();
                }
            } else if wparam.0 == TIMER_PREVIEW_ANIM {
                let mut pos_cmd: Option<(HWND, i32, i32, bool)> = None;
                PREVIEW_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            let t = (st.anim_start.elapsed().as_secs_f32() / 0.12).clamp(0.0, 1.0);
                            let eased = 1.0 - (1.0 - t).powi(3);
                            let dy = ((1.0 - eased) * st.slide_px as f32).round() as i32;
                            pos_cmd = Some((st.hwnd, st.target_x, st.target_y + dy, t >= 1.0));
                        }
                    }
                });
                if let Some((h, x, y, done)) = pos_cmd {
                    let _ = SetWindowPos(
                        h,
                        HWND_TOPMOST,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
                    );
                    if done {
                        let _ = KillTimer(h, TIMER_PREVIEW_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut should_capture = false;
            PREVIEW_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let (hc, hcl) = st.hit_test(px / sc, py / sc);
                        st.pressed_card = hc;
                        st.pressed_close = hcl;
                        should_capture = hc.is_some() || hcl.is_some();
                        if hcl.is_some() {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            });
            if should_capture {
                let _ = SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let _ = KillTimer(hwnd, TIMER_PREVIEW_LEAVE);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            PREVIEW_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if !st.tracking_mouse {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut tme);
                            st.tracking_mouse = true;
                        }
                        let sc = st.scale();
                        let (hc, hcl) = st.hit_test(px / sc, py / sc);
                        if hc != st.hovered_card || hcl != st.hovered_close {
                            st.hovered_card = hc;
                            st.hovered_close = hcl;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            let mut has_press = false;
            PREVIEW_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        st.hovered_card = None;
                        st.hovered_close = None;
                        has_press = st.pressed_card.is_some() || st.pressed_close.is_some();
                    }
                }
            });
            if !has_press {
                // 140ms grace period so crossing the 8px gap back to the bar never flickers
                SetTimer(hwnd, TIMER_PREVIEW_LEAVE, 140, None);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            PREVIEW_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.pressed_card = None;
                        st.pressed_close = None;
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut to_close: Option<HWND> = None;
            PREVIEW_STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        let sc = st.scale();
                        let (hc, _) = st.hit_test(px / sc, py / sc);
                        if let Some(idx) = hc {
                            to_close = st.cards.get(idx).map(|c| c.target_hwnd);
                        }
                    }
                }
            });
            hide();
            if let Some(target) = to_close {
                if IsWindow(target).as_bool() {
                    crate::windows_track::close_window(target);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut had_press = false;
            let mut action: Option<(HWND, bool)> = None;
            PREVIEW_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let pressed_card = st.pressed_card.take();
                        let pressed_close = st.pressed_close.take();
                        had_press = pressed_card.is_some() || pressed_close.is_some();
                        let sc = st.scale();
                        let dx = px / sc;
                        let dy = py / sc;
                        let (hc, _) = st.hit_test(dx, dy);
                        if let Some(idx) = pressed_close {
                            if let Some(card) = st.cards.get(idx) {
                                if hit_close_forgiving(card.close_rect, dx, dy, 4.0) {
                                    action = Some((card.target_hwnd, true));
                                }
                            }
                        } else if let Some(idx) = pressed_card {
                            if hc == Some(idx) {
                                if let Some(card) = st.cards.get(idx) {
                                    action = Some((card.target_hwnd, false));
                                }
                            }
                        }
                    }
                }
            });
            if had_press {
                let _ = ReleaseCapture();
            }
            hide();
            if let Some((target, is_close)) = action {
                if IsWindow(target).as_bool() {
                    if is_close {
                        crate::windows_track::close_window(target);
                    } else {
                        crate::windows_track::restore_and_focus_window(target);
                    }
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_init(material: BackdropMaterial, glass_opacity: u8, dark: bool) {
    if PREVIEW_STATE.with(|c| c.borrow().is_some()) {
        return;
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyPreviewClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(preview_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class_name,
            w!("TinyPreview"),
            WS_POPUP,
            0,
            0,
            240,
            160,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        backdrop::apply_popup_backdrop(hwnd, material, BarMode::Floating, dark, glass_opacity);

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
                width: 1,
                height: 1,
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

        let Ok(title_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            TITLE_FONT_DIP,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis_trimming(&dwrite, &title_fmt);

        let Ok(icon_fmt) = dwrite.CreateTextFormat(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            10.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = icon_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        PREVIEW_STATE.with(|cell| {
            *cell.borrow_mut() = Some(PreviewState {
                hwnd,
                dpi,
                material,
                glass_opacity,
                dark,
                cards: Vec::new(),
                dip_w: 240.0,
                dip_h: 160.0,
                hovered_card: None,
                hovered_close: None,
                pressed_card: None,
                pressed_close: None,
                tracking_mouse: false,
                anim_start: Instant::now(),
                target_x: 0,
                target_y: 0,
                slide_px: 8,
                px_w: 1,
                px_h: 1,
                d2d,
                _dwrite: dwrite,
                rt,
                title_fmt,
                icon_fmt,
            });
        });
    }
}

/// Fits source dimensions `(sw, sh)` inside `(max_w, max_h)` while preserving true aspect ratio
/// (letterbox instead of stretching ultra-wide or ultra-tall windows).
fn fit_thumb_size(sw: f32, sh: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    let (sw, sh) = if sw > 0.0 && sh > 0.0 {
        (sw, sh)
    } else {
        (16.0, 9.0)
    };
    let scale = (max_w / sw).min(max_h / sh);
    ((sw * scale).max(1.0), (sh * scale).max(1.0))
}

/// Shows a side-by-side live GPU DWM thumbnail carousel for 1..=4 windows of an app.
pub fn show_windows(
    targets: &[(HWND, String)],
    anchor_center_x: i32,
    bar_top_y: i32,
    material: BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
) {
    let live: Vec<(HWND, String)> = targets
        .iter()
        .filter(|(h, _)| unsafe { IsWindow(*h).as_bool() })
        .take(MAX_CARDS)
        .cloned()
        .collect();
    if live.is_empty() {
        return;
    }
    ensure_init(material, glass_opacity, dark);

    let mut pos_cmd: Option<(HWND, i32, i32, i32, i32, bool)> = None;
    PREVIEW_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return;
        };
        let Some(st) = b.as_mut() else {
            return;
        };
        unsafe {
            st.unregister_all_thumbs();
            st.material = material;
            st.glass_opacity = glass_opacity;
            st.dark = dark;
            st.hovered_card = None;
            st.hovered_close = None;
            st.pressed_card = None;

            let dpi = taskbar_native::monitor_dpi_at(anchor_center_x, bar_top_y);
            let sc = dpi / 96.0;
            let count = live.len();
            // Slightly tighter card width when showing 3–4 windows side-by-side
            let max_w = if count >= 3 { 184.0 } else { MAX_THUMB_W };
            let max_h = if count >= 3 { 112.0 } else { MAX_THUMB_H };

            struct PendingCard {
                target_hwnd: HWND,
                title: String,
                hthumb: isize,
                tw: f32,
                th: f32,
            }
            let mut pending: Vec<PendingCard> = Vec::with_capacity(count);
            let mut row_h = 84.0_f32;

            for (target_hwnd, title) in live {
                let Ok(hthumb) = DwmRegisterThumbnail(st.hwnd, target_hwnd) else {
                    continue;
                };
                let src_sz = DwmQueryThumbnailSourceSize(hthumb).unwrap_or_default();
                let (tw, th) = fit_thumb_size(src_sz.cx as f32, src_sz.cy as f32, max_w, max_h);
                row_h = row_h.max(th);
                pending.push(PendingCard {
                    target_hwnd,
                    title,
                    hthumb,
                    tw,
                    th,
                });
            }

            if pending.is_empty() {
                return;
            }

            let mut cur_x = PAD;
            let mut total_w = PAD;
            let card_h = HEADER_H + row_h + 6.0;

            for (i, pc) in pending.into_iter().enumerate() {
                if i > 0 {
                    cur_x += CARD_GAP;
                }
                let card_w = pc.tw.max(108.0) + 8.0;
                let card_rect = D2D_RECT_F {
                    left: cur_x,
                    top: PAD - 2.0,
                    right: cur_x + card_w,
                    bottom: PAD - 2.0 + card_h,
                };
                // WCAG 2.2 SC 2.5.8 minimum 24x24 DIP target size for close button
                let close_rect = D2D_RECT_F {
                    left: card_rect.right - 26.0,
                    top: card_rect.top + 1.0,
                    right: card_rect.right - 2.0,
                    bottom: card_rect.top + 25.0,
                };

                // Center thumbnail both horizontally and vertically inside card
                let thumb_left = card_rect.left + (card_w - pc.tw) * 0.5;
                let thumb_top = card_rect.top + HEADER_H + (row_h - pc.th) * 0.5;
                let dest = RECT {
                    left: (thumb_left * sc).round() as i32,
                    top: (thumb_top * sc).round() as i32,
                    right: ((thumb_left + pc.tw) * sc).round() as i32,
                    bottom: ((thumb_top + pc.th) * sc).round() as i32,
                };
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION
                        | DWM_TNP_VISIBLE
                        | DWM_TNP_OPACITY
                        | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: dest,
                    opacity: 255,
                    fVisible: true.into(),
                    fSourceClientAreaOnly: false.into(),
                    ..Default::default()
                };
                let _ = DwmUpdateThumbnailProperties(pc.hthumb, &props);

                st.cards.push(PreviewCard {
                    target_hwnd: pc.target_hwnd,
                    title: pc.title,
                    hthumb: pc.hthumb,
                    rect: card_rect,
                    close_rect,
                });

                cur_x += card_w;
                total_w = cur_x + PAD;
            }

            let dip_w = total_w;
            let dip_h = card_h + PAD * 2.0 - 4.0;
            let px_w = (dip_w * sc).round() as i32;
            let px_h = (dip_h * sc).round() as i32;

            st.dpi = dpi;
            st.dip_w = dip_w;
            st.dip_h = dip_h;
            st.px_w = px_w.max(1) as u32;
            st.px_h = px_h.max(1) as u32;
            st.rt.SetDpi(dpi, dpi);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w.max(1) as u32,
                height: px_h.max(1) as u32,
            });
            backdrop::apply_popup_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);

            let mon = taskbar_native::monitor_rect_at(anchor_center_x, bar_top_y);
            let margin = (8.0 * sc).round() as i32;
            let gap = (8.0 * sc).round() as i32;
            let x = (anchor_center_x - px_w / 2)
                .clamp(mon.left + margin, (mon.right - px_w - margin).max(mon.left + margin));
            let y = (bar_top_y - px_h - gap)
                .clamp(mon.top + margin, (mon.bottom - px_h - margin).max(mon.top + margin));

            let _ = KillTimer(st.hwnd, TIMER_PREVIEW_LEAVE);
            let slide_px = (8.0 * sc).round() as i32;
            let already_visible = IsWindowVisible(st.hwnd).as_bool();
            st.target_x = x;
            st.target_y = y;
            st.slide_px = slide_px;
            st.anim_start = Instant::now();
            let start_y = if already_visible { y } else { y + slide_px };
            pos_cmd = Some((st.hwnd, x, start_y, px_w, px_h, !already_visible));
        }
    });
    // Invariant 1: call SetWindowPos only after releasing PREVIEW_STATE borrow
    if let Some((hwnd, x, y, px_w, px_h, animate)) = pos_cmd {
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
            if animate {
                SetTimer(hwnd, TIMER_PREVIEW_ANIM, 16, None);
            } else {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_ANIM);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// Arms a short grace timer (220 ms) before hiding the preview so the user can
/// move the cursor smoothly across the gap from a taskbar icon into the thumbnail.
pub fn hide_soon() {
    let target: Option<HWND> = PREVIEW_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                unsafe {
                    if IsWindowVisible(st.hwnd).as_bool() {
                        return Some(st.hwnd);
                    }
                }
            }
        }
        None
    });
    if let Some(hwnd) = target {
        unsafe {
            SetTimer(hwnd, TIMER_PREVIEW_LEAVE, 220, None);
        }
    }
}

pub fn hide() {
    let mut hide_hwnd: Option<HWND> = None;
    PREVIEW_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.unregister_all_thumbs();
                st.pressed_card = None;
                st.pressed_close = None;
                st.hovered_card = None;
                st.hovered_close = None;
                unsafe {
                    let _ = KillTimer(st.hwnd, TIMER_PREVIEW_LEAVE);
                    let _ = KillTimer(st.hwnd, TIMER_PREVIEW_ANIM);
                    if IsWindowVisible(st.hwnd).as_bool() {
                        hide_hwnd = Some(st.hwnd);
                    }
                }
            }
        }
    });
    // Invariant 1: ShowWindow(SW_HIDE) dispatches synchronous messages; drop borrow first
    if let Some(hwnd) = hide_hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn is_open() -> bool {
    PREVIEW_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                return unsafe { IsWindowVisible(st.hwnd).as_bool() };
            }
        }
        false
    })
}

pub fn is_cursor_inside() -> bool {
    PREVIEW_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                unsafe {
                    if !IsWindowVisible(st.hwnd).as_bool() {
                        return false;
                    }
                    let mut pt = POINT::default();
                    let mut rc = RECT::default();
                    if GetCursorPos(&mut pt).is_ok() && GetWindowRect(st.hwnd, &mut rc).is_ok() {
                        return pt.x >= rc.left
                            && pt.x <= rc.right
                            && pt.y >= rc.top
                            && pt.y <= rc.bottom;
                    }
                }
            }
        }
        false
    })
}

const TITLE_FONT_DIP: f32 = 12.5;

fn close_pill_colors(
    pal: &crate::theme::ThemePalette,
    hot: bool,
) -> (D2D1_COLOR_F, D2D1_COLOR_F) {
    if hot {
        let bg = if crate::system_info::is_high_contrast() {
            pal.danger_hover
        } else {
            // #C42B1C Windows 11 danger pill gives >= 3:1 interactive target boundary on dark/light
            rgba(0.769, 0.169, 0.110, 1.0)
        };
        let fg = if crate::system_info::is_high_contrast() {
            pal.accent_fg
        } else {
            rgba(0.98, 0.99, 1.0, 1.0)
        };
        (bg, fg)
    } else {
        (rgba(pal.fg.r, pal.fg.g, pal.fg.b, 0.12), pal.fg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blend_over(fg: D2D1_COLOR_F, bg: D2D1_COLOR_F) -> D2D1_COLOR_F {
        let a = fg.a.clamp(0.0, 1.0);
        rgba(
            fg.r * a + bg.r * (1.0 - a),
            fg.g * a + bg.g * (1.0 - a),
            fg.b * a + bg.b * (1.0 - a),
            1.0,
        )
    }

    #[test]
    fn test_fit_thumb_size_preserves_aspect_ratio() {
        let (w, h) = fit_thumb_size(1920.0, 1080.0, 216.0, 126.0);
        assert!((w - 216.0).abs() < 0.01);
        assert!((w / h - (16.0 / 9.0)).abs() < 0.01);

        // Ultrawide stays letterboxed inside bounds (not stretched)
        let (uw, uh) = fit_thumb_size(3440.0, 1080.0, 216.0, 126.0);
        assert!((uw - 216.0).abs() < 0.01);
        assert!(uh <= 126.0);
        assert!((uw / uh - (3440.0 / 1080.0)).abs() < 0.01);

        // Tall portrait stays inside max_h
        let (pw, ph) = fit_thumb_size(500.0, 1000.0, 216.0, 126.0);
        assert!((ph - 126.0).abs() < 0.01);
        assert!((pw - 63.0).abs() < 0.01);
    }

    #[test]
    fn test_preview_title_size_and_close_pill_contrast() {
        assert!((TITLE_FONT_DIP - 12.5).abs() < 0.01);
        for dark in [true, false] {
            let pal = palette(AccentPreset::Monochrome, dark, 100);
            let (rest_bg, rest_fg) = close_pill_colors(&pal, false);
            assert!((rest_bg.a - 0.12).abs() < 0.01);
            let rest_surface = blend_over(rest_bg, pal.solid_bg);
            assert!(
                crate::theme::contrast_ratio(rest_fg, rest_surface) >= 4.5,
                "dark={dark}: rest close glyph contrast < 4.5"
            );

            let (hot_bg, hot_fg) = close_pill_colors(&pal, true);
            let hot_surface = blend_over(hot_bg, pal.solid_bg);
            assert!(
                crate::theme::contrast_ratio(hot_surface, pal.solid_bg) >= 3.0,
                "dark={dark}: hot close pill boundary contrast < 3.0"
            );
            assert!(
                crate::theme::contrast_ratio(hot_fg, hot_surface) >= 4.5,
                "dark={dark}: hot close glyph contrast < 4.5"
            );
        }
    }
}
