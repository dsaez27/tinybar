use std::cell::RefCell;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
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
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    LoadCursorW, RegisterClassExW, SetForegroundWindow, SetWindowPos, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MSG, SWP_SHOWWINDOW, SW_SHOW, WA_INACTIVE,
    WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCACTIVATE, WM_PAINT, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{BackdropMaterial, BarMode, BlurLevel, Config};
use crate::taskbar_native;
use crate::theme::{apply_ellipsis_trimming, palette, rgba};
use crate::windows_track::AppItem;

const WM_MOUSELEAVE: u32 = 0x02A3;
const MENU_W: f32 = 276.0;
const PAD: f32 = 10.0;

#[derive(Clone, PartialEq, Eq)]
pub enum MenuAction {
    None,
    SetMaterial(BackdropMaterial),
    SetBlur(BlurLevel),
    SetOpacity(u8),
    SetMode(BarMode),
    #[allow(dead_code)]
    ToggleCompactWidth,
    ToggleAutoHide,
    PinOrUnpinApp(String),
    CloseApp(Vec<HWND>),
    OpenSettings,
    OpenConfig,
    Quit,
}

#[derive(Clone)]
struct MenuZone {
    rect: D2D_RECT_F,
    action: MenuAction,
}

struct GlassMenuState {
    hwnd: HWND,
    dpi: f32,
    cfg: Config,
    dark: bool,
    app_pin_info: Option<(String, &'static str, Vec<HWND>)>, // (icon_key, pin_label, all_hwnds)
    dip_w: f32,
    dip_h: f32,
    zones: Vec<MenuZone>,
    hovered: Option<MenuAction>,
    pressed: Option<MenuAction>,
    tracking_mouse: bool,
    chosen: MenuAction,
    done: bool,
    _d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    sec_fmt: IDWriteTextFormat,
    row_fmt: IDWriteTextFormat,
    pill_fmt: IDWriteTextFormat,
}

thread_local! {
    static MENU_STATE: RefCell<Option<GlassMenuState>> = const { RefCell::new(None) };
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

impl GlassMenuState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn hit_test(&self, dx: f32, dy: f32) -> Option<MenuAction> {
        for z in &self.zones {
            if dx >= z.rect.left && dx <= z.rect.right && dy >= z.rect.top && dy <= z.rect.bottom {
                return Some(z.action.clone());
            }
        }
        None
    }

    fn request_paint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn paint(&mut self) {
        self.zones.clear();
        let w = self.dip_w;
        let h = self.dip_h;
        let (eff_mat, eff_op) =
            backdrop::popup_backdrop_params(self.cfg.material, self.cfg.glass_opacity);
        let pal = palette(self.cfg.accent, self.dark, eff_op);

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
            let Ok(muted_b) = self.rt.CreateSolidColorBrush(&pal.muted, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(hover_b) = self.rt.CreateSolidColorBrush(&pal.hover_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(card_b) = self.rt.CreateSolidColorBrush(&pal.card_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(border_b) = self.rt.CreateSolidColorBrush(&pal.border, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(accent_b) = self.rt.CreateSolidColorBrush(&pal.accent, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(danger_b) = self.rt.CreateSolidColorBrush(&pal.danger_hover, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            // Outer glass rim
            let outer_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            self.rt.DrawRoundedRectangle(&outer_rr, &border_b, 1.0, None);

            let inner_w = w - PAD * 2.0;
            let mut y = PAD;

            // Optional app-specific section
            if let Some((ref icon_key, pin_lbl, ref hwnds)) = self.app_pin_info {
                let r1 = D2D_RECT_F {
                    left: PAD,
                    top: y,
                    right: w - PAD,
                    bottom: y + 28.0,
                };
                let act1 = MenuAction::PinOrUnpinApp(icon_key.clone());
                self.zones.push(MenuZone {
                    rect: r1,
                    action: act1.clone(),
                });
                if self.hovered.as_ref() == Some(&act1) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r1,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hover_b);
                }
                draw_text(
                    &self.rt,
                    &self.row_fmt,
                    pin_lbl,
                    D2D_RECT_F {
                        left: r1.left + 8.0,
                        ..r1
                    },
                    &fg_b,
                );
                y += 30.0;

                if !hwnds.is_empty() {
                    let r2 = D2D_RECT_F {
                        left: PAD,
                        top: y,
                        right: w - PAD,
                        bottom: y + 28.0,
                    };
                    let act2 = MenuAction::CloseApp(hwnds.clone());
                    self.zones.push(MenuZone {
                        rect: r2,
                        action: act2.clone(),
                    });
                    if self.hovered.as_ref() == Some(&act2) {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: r2,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        };
                        self.rt.FillRoundedRectangle(&rr, &danger_b);
                    }
                    let close_lbl = if hwnds.len() > 1 {
                        format!("Cerrar ventanas ({})", hwnds.len())
                    } else {
                        "Cerrar ventana".to_string()
                    };
                    draw_text(
                        &self.rt,
                        &self.row_fmt,
                        &close_lbl,
                        D2D_RECT_F {
                            left: r2.left + 8.0,
                            ..r2
                        },
                        &fg_b,
                    );
                    y += 30.0;
                }

                // Divider
                y += 3.0;
                self.rt.DrawLine(
                    D2D_POINT_2F { x: PAD + 2.0, y },
                    D2D_POINT_2F {
                        x: w - PAD - 2.0,
                        y,
                    },
                    &border_b,
                    1.0,
                    None,
                );
                y += 7.0;
            }

            // Section: Material
            draw_text(
                &self.rt,
                &self.sec_fmt,
                "Material",
                D2D_RECT_F {
                    left: PAD + 2.0,
                    top: y,
                    right: w - PAD,
                    bottom: y + 16.0,
                },
                &muted_b,
            );
            y += 18.0;
            let mats = [
                (BackdropMaterial::Glass, "Glass"),
                (BackdropMaterial::Acrylic, "Acrylic"),
                (BackdropMaterial::Mica, "Mica"),
                (BackdropMaterial::Solid, "Sólido"),
            ];
            let gap = 5.0_f32;
            let mat_w = (inner_w - gap * 3.0) / 4.0;
            for (i, (m, lbl)) in mats.iter().enumerate() {
                let x = PAD + i as f32 * (mat_w + gap);
                let pr = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + mat_w,
                    bottom: y + 26.0,
                };
                let act = MenuAction::SetMaterial(*m);
                self.zones.push(MenuZone {
                    rect: pr,
                    action: act.clone(),
                });
                let active = self.cfg.material == *m
                    || (*m == BackdropMaterial::Mica && self.cfg.material == BackdropMaterial::MicaAlt);
                let rr = D2D1_ROUNDED_RECT {
                    rect: pr,
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                self.rt.FillRoundedRectangle(
                    &rr,
                    if active || self.hovered.as_ref() == Some(&act) {
                        &hover_b
                    } else {
                        &card_b
                    },
                );
                self.rt.DrawRoundedRectangle(
                    &rr,
                    if active { &accent_b } else { &border_b },
                    if active { 1.4 } else { 1.0 },
                    None,
                );
                draw_text(&self.rt, &self.pill_fmt, lbl, pr, &fg_b);
            }
            y += 34.0;

            // Section: Blur (Desenfoque)
            draw_text(
                &self.rt,
                &self.sec_fmt,
                "Desenfoque (Blur)",
                D2D_RECT_F {
                    left: PAD + 2.0,
                    top: y,
                    right: w - PAD,
                    bottom: y + 16.0,
                },
                &muted_b,
            );
            y += 18.0;
            let blurs = [
                (BlurLevel::None, "Sin blur"),
                (BlurLevel::Soft, "Suave"),
                (BlurLevel::Strong, "Fuerte"),
            ];
            let blur_w = (inner_w - gap * 2.0) / 3.0;
            for (i, (b, lbl)) in blurs.iter().enumerate() {
                let x = PAD + i as f32 * (blur_w + gap);
                let pr = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + blur_w,
                    bottom: y + 26.0,
                };
                let act = MenuAction::SetBlur(*b);
                let is_glass = self.cfg.material == BackdropMaterial::Glass;
                if is_glass {
                    self.zones.push(MenuZone {
                        rect: pr,
                        action: act.clone(),
                    });
                }
                let active = is_glass && self.cfg.blur_level == *b;
                let hovered = is_glass && self.hovered.as_ref() == Some(&act);
                let rr = D2D1_ROUNDED_RECT {
                    rect: pr,
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                self.rt.FillRoundedRectangle(
                    &rr,
                    if active || hovered {
                        &hover_b
                    } else {
                        &card_b
                    },
                );
                self.rt.DrawRoundedRectangle(
                    &rr,
                    if active { &accent_b } else { &border_b },
                    if active { 1.4 } else { 1.0 },
                    None,
                );
                draw_text(
                    &self.rt,
                    &self.pill_fmt,
                    lbl,
                    pr,
                    if is_glass { &fg_b } else { &muted_b },
                );
            }
            y += 34.0;

            // Section: Opacidad rápida
            let op_hdr = format!("Opacidad ({}%)", self.cfg.glass_opacity);
            draw_text(
                &self.rt,
                &self.sec_fmt,
                &op_hdr,
                D2D_RECT_F {
                    left: PAD + 2.0,
                    top: y,
                    right: w - PAD,
                    bottom: y + 16.0,
                },
                &muted_b,
            );
            y += 18.0;
            let ops: [(u8, &str); 5] = [
                (0, "0%"),
                (15, "15%"),
                (35, "35%"),
                (65, "65%"),
                (100, "100%"),
            ];
            let op_w = (inner_w - gap * 4.0) / 5.0;
            for (i, (val, lbl)) in ops.iter().enumerate() {
                let x = PAD + i as f32 * (op_w + gap);
                let pr = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + op_w,
                    bottom: y + 24.0,
                };
                let act = MenuAction::SetOpacity(*val);
                self.zones.push(MenuZone {
                    rect: pr,
                    action: act.clone(),
                });
                let active = self.cfg.glass_opacity == *val;
                let rr = D2D1_ROUNDED_RECT {
                    rect: pr,
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                self.rt.FillRoundedRectangle(
                    &rr,
                    if active || self.hovered.as_ref() == Some(&act) {
                        &hover_b
                    } else {
                        &card_b
                    },
                );
                self.rt.DrawRoundedRectangle(
                    &rr,
                    if active { &accent_b } else { &border_b },
                    if active { 1.4 } else { 1.0 },
                    None,
                );
                draw_text(&self.rt, &self.pill_fmt, lbl, pr, &fg_b);
            }
            y += 32.0;

            // Divider
            y += 2.0;
            self.rt.DrawLine(
                D2D_POINT_2F { x: PAD + 2.0, y },
                D2D_POINT_2F {
                    x: w - PAD - 2.0,
                    y,
                },
                &border_b,
                1.0,
                None,
            );
            y += 8.0;

            // Quick bar layout toggles (Flotante / Borde + Corto / Auto-ocultar)
            let half_w = (inner_w - gap) / 2.0;
            let layout_pills = [
                (
                    MenuAction::SetMode(if self.cfg.mode == BarMode::Floating {
                        BarMode::Edge
                    } else {
                        BarMode::Floating
                    }),
                    if self.cfg.mode == BarMode::Floating {
                        "Modo: Flotante"
                    } else {
                        "Modo: Borde"
                    },
                    self.cfg.mode == BarMode::Floating,
                ),
                (
                    MenuAction::ToggleAutoHide,
                    if self.cfg.auto_hide {
                        "Auto-ocultar ✓"
                    } else {
                        "Auto-ocultar"
                    },
                    self.cfg.auto_hide,
                ),
            ];
            for (i, (act, lbl, active)) in layout_pills.iter().enumerate() {
                let x = PAD + i as f32 * (half_w + gap);
                let pr = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + half_w,
                    bottom: y + 26.0,
                };
                self.zones.push(MenuZone {
                    rect: pr,
                    action: act.clone(),
                });
                let rr = D2D1_ROUNDED_RECT {
                    rect: pr,
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                self.rt.FillRoundedRectangle(
                    &rr,
                    if *active || self.hovered.as_ref() == Some(act) {
                        &hover_b
                    } else {
                        &card_b
                    },
                );
                self.rt.DrawRoundedRectangle(
                    &rr,
                    if *active { &accent_b } else { &border_b },
                    if *active { 1.3 } else { 1.0 },
                    None,
                );
                draw_text(&self.rt, &self.pill_fmt, lbl, pr, &fg_b);
            }
            y += 34.0;

            // Divider
            y += 2.0;
            self.rt.DrawLine(
                D2D_POINT_2F { x: PAD + 2.0, y },
                D2D_POINT_2F {
                    x: w - PAD - 2.0,
                    y,
                },
                &border_b,
                1.0,
                None,
            );
            y += 7.0;

            // Action rows (with crisp Segoe Fluent Icons)
            let rows = [
                (MenuAction::OpenSettings, "\u{E713}", "Configuración de TinyBar…", false),
                (MenuAction::OpenConfig, "\u{E8E5}", "Abrir config.toml", false),
                (MenuAction::Quit, "\u{E7E8}", "Salir (restaurar barra de Windows)", true),
            ];
            let icon_fmt_opt = self._dwrite
                .CreateTextFormat(
                    w!("Segoe Fluent Icons"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.5,
                    w!(""),
                )
                .ok();
            if let Some(ref ifmt) = icon_fmt_opt {
                let _ = ifmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = ifmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            for (act, glyph, lbl, is_danger) in rows {
                let rr_box = D2D_RECT_F {
                    left: PAD,
                    top: y,
                    right: w - PAD,
                    bottom: y + 28.0,
                };
                self.zones.push(MenuZone {
                    rect: rr_box,
                    action: act.clone(),
                });
                if self.hovered.as_ref() == Some(&act) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: rr_box,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    };
                    self.rt.FillRoundedRectangle(
                        &rr,
                        if is_danger { &danger_b } else { &hover_b },
                    );
                }
                if let Some(ref ifmt) = icon_fmt_opt {
                    draw_text(
                        &self.rt,
                        ifmt,
                        glyph,
                        D2D_RECT_F {
                            left: rr_box.left + 6.0,
                            right: rr_box.left + 26.0,
                            ..rr_box
                        },
                        &muted_b,
                    );
                }
                draw_text(
                    &self.rt,
                    &self.row_fmt,
                    lbl,
                    D2D_RECT_F {
                        left: rr_box.left + 28.0,
                        ..rr_box
                    },
                    &fg_b,
                );
                y += 30.0;
            }

            let _ = self.rt.EndDraw(None, None);
        }
    }
}

unsafe extern "system" fn menu_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            MENU_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                MENU_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.done = true;
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                MENU_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.done = true;
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            MENU_STATE.with(|cell| {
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
                        let next = st.hit_test(px / sc, py / sc);
                        if next != st.hovered {
                            st.hovered = next;
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            MENU_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        if st.hovered.is_some() {
                            st.hovered = None;
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            MENU_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        st.pressed = st.hit_test(px / sc, py / sc);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            MENU_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let released = st.hit_test(px / sc, py / sc);
                        let pressed = st.pressed.take();
                        if let Some(act) = released {
                            if pressed.as_ref() == Some(&act) {
                                st.chosen = act;
                                st.done = true;
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            MENU_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.done = true;
                    }
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn show_context_menu(
    _owner_hwnd: HWND,
    cfg: &Config,
    app_target: Option<&AppItem>,
) -> MenuAction {
    let app_pin_info = app_target.map(|app| {
        let lbl = if app.is_pinned {
            "Desfijar de TinyBar"
        } else {
            "Fijar en TinyBar"
        };
        (app.icon_key.clone(), lbl, app.all_hwnds.clone())
    });

    let app_extra_h = match &app_pin_info {
        Some((_, _, hwnds)) if !hwnds.is_empty() => 70.0_f32,
        Some(_) => 40.0_f32,
        None => 0.0_f32,
    };
    let dip_w = MENU_W;
    let dip_h = PAD * 2.0 + app_extra_h + 295.0;

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyGlassMenuClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menu_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name,
            w!("TinyMenu"),
            WS_POPUP,
            0,
            0,
            280,
            300,
            None,
            None,
            hinstance,
            None,
        ) else {
            return MenuAction::None;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let sc = dpi / 96.0;
        let px_w = (dip_w * sc).round() as i32;
        let px_h = (dip_h * sc).round() as i32;

        let dark = backdrop::is_dark_mode();
        backdrop::apply_popup_backdrop(hwnd, cfg.material, BarMode::Floating, dark, cfg.glass_opacity);

        let Ok(d2d): windows::core::Result<ID2D1Factory> =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
        else {
            let _ = DestroyWindow(hwnd);
            return MenuAction::None;
        };
        let Ok(dwrite): windows::core::Result<IDWriteFactory> =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
        else {
            let _ = DestroyWindow(hwnd);
            return MenuAction::None;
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
                width: px_w.max(1) as u32,
                height: px_h.max(1) as u32,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let Ok(rt) = d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
            let _ = DestroyWindow(hwnd);
            return MenuAction::None;
        };
        rt.SetDpi(dpi, dpi);
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        let Ok(sec_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            10.5,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return MenuAction::None;
        };
        let _ = sec_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = sec_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis_trimming(&dwrite, &sec_fmt);

        let Ok(row_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            12.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return MenuAction::None;
        };
        let _ = row_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = row_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis_trimming(&dwrite, &row_fmt);

        let Ok(pill_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return MenuAction::None;
        };
        let _ = pill_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = pill_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        apply_ellipsis_trimming(&dwrite, &pill_fmt);

        MENU_STATE.with(|cell| {
            *cell.borrow_mut() = Some(GlassMenuState {
                hwnd,
                dpi,
                cfg: cfg.clone(),
                dark,
                app_pin_info,
                dip_w,
                dip_h,
                zones: Vec::new(),
                hovered: None,
                pressed: None,
                tracking_mouse: false,
                chosen: MenuAction::None,
                done: false,
                _d2d: d2d,
                _dwrite: dwrite,
                rt,
                sec_fmt,
                row_fmt,
                pill_fmt,
            });
        });

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = taskbar_native::monitor_rect_at(pt.x, pt.y);
        let margin = (10.0 * sc).round() as i32;
        let gap = (6.0 * sc).round() as i32;
        let x = pt
            .x
            .clamp(mon.left + margin, (mon.right - px_w - margin).max(mon.left + margin));
        // Prefer above cursor; flip below cursor if near top of monitor
        let y = if pt.y - px_h - gap >= mon.top + margin {
            pt.y - px_h - gap
        } else {
            (pt.y + gap).clamp(mon.top + margin, (mon.bottom - px_h - margin).max(mon.top + margin))
        };

        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        // Modal message pump until user clicks an option, presses Esc, or clicks outside
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            let finished = MENU_STATE.with(|cell| {
                cell.borrow().as_ref().map(|s| s.done).unwrap_or(true)
            });
            if finished {
                break;
            }
        }

        let chosen = MENU_STATE.with(|cell| {
            cell.borrow_mut()
                .take()
                .map(|s| s.chosen)
                .unwrap_or(MenuAction::None)
        });
        let _ = DestroyWindow(hwnd);
        chosen
    }
}
