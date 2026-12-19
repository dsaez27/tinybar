use std::cell::RefCell;
use std::mem::size_of;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCACTIVATE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode};
use crate::system_info::{
    self, BatteryState, NetworkState, SystemSnapshot, VolumeState,
};
use crate::taskbar_native;
use crate::theme::{
    apply_ellipsis_trimming, palette, rgba, RADIUS_MD, RADIUS_SM, SPACE_SM,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_BRIGHTNESS_READY: u32 = 0x8000 + 81;
const QS_W: f32 = 340.0;
const QS_H: f32 = 412.0;
const TIMER_QS_ANIM: usize = 31;
const PAD: f32 = 14.0;
const CARD_GAP: f32 = 10.0;
const FOOTER_H: f32 = 44.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum QsHit {
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    Tile(usize),
    MuteBtn,
    SoundSettings,
    DisplayRow,
    BatteryBtn,
    TinyBarSettings,
    WinSettings,
}

enum QsAction {
    None,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    ToggleMute,
    OpenUri(&'static str),
    OpenTinyBarSettings,
}

struct TileDef {
    glyph: &'static str,
    label: &'static str,
    uri: &'static str,
}

const TILES: [TileDef; 6] = [
    TileDef {
        glyph: "\u{E701}", // Wifi / Network
        label: "Red",
        uri: "ms-settings:network",
    },
    TileDef {
        glyph: "\u{E702}", // Bluetooth
        label: "Bluetooth",
        uri: "ms-settings:bluetooth",
    },
    TileDef {
        glyph: "\u{E83F}", // Battery / Energy Saver
        label: "Ahorro",
        uri: "ms-settings:batterysaver",
    },
    TileDef {
        glyph: "\u{E709}", // Airplane
        label: "Modo avión",
        uri: "ms-settings:network-airplanemode",
    },
    TileDef {
        glyph: "\u{E776}", // Accessibility
        label: "Accesibilidad",
        uri: "ms-settings:easeofaccess",
    },
    TileDef {
        glyph: "\u{E708}", // Night light / Quiet hours
        label: "Luz nocturna",
        uri: "ms-settings:nightlight",
    },
];

struct QsState {
    hwnd: HWND,
    owner_hwnd: HWND,
    open_settings_msg: u32,
    dpi: f32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    vol: VolumeState,
    brightness: u8,
    brightness_supported: bool,
    net: NetworkState,
    battery: Option<BatteryState>,
    hovered: Option<QsHit>,
    pressed: Option<QsHit>,
    dragging_vol: bool,
    dragging_bright: bool,
    tracking_mouse: bool,
    opening: bool,
    programmatic_hide: bool,
    anim_start: Instant,
    last_deactivated: Option<Instant>,
    target_x: i32,
    target_y: i32,
    slide_px: i32,
    px_w: u32,
    px_h: u32,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    title_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    tile_lbl_fmt: IDWriteTextFormat,
    pct_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    icon_lg_fmt: IDWriteTextFormat,
    zones: Vec<(D2D_RECT_F, QsHit)>,
    vol_track: Option<D2D_RECT_F>,
    bright_track: Option<D2D_RECT_F>,
}

thread_local! {
    static QS_STATE: RefCell<Option<QsState>> = const { RefCell::new(None) };
}

impl QsState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn request_paint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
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
                self.request_paint();
            }
        }
    }

    fn hit_test(&self, dx: f32, dy: f32) -> Option<QsHit> {
        for (r, hit) in &self.zones {
            if dx >= r.left && dx <= r.right && dy >= r.top && dy <= r.bottom {
                return Some(*hit);
            }
        }
        None
    }

    fn paint(&mut self) {
        self.zones.clear();
        self.vol_track = None;
        self.bright_track = None;

        let w = QS_W;
        let h = QS_H;
        let dark = self.dark;
        let pal = palette(self.accent, dark, self.glass_opacity);

        unsafe {
            self.rt.BeginDraw();
            // Match taskbar backdrop & opacity 1:1 (Glass, Acrylic, Mica, Mica Alt, Solid)
            if self.material == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(self.material) {
                self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
            }

            let (
                Ok(fg_b),
                Ok(muted_b),
                Ok(card_b),
                Ok(hover_b),
                Ok(border_b),
                Ok(spec_b),
                Ok(accent_b),
                Ok(accent_fg_b),
                Ok(track_b),
                Ok(footer_b),
            ) = (
                self.rt.CreateSolidColorBrush(&pal.fg, None),
                self.rt.CreateSolidColorBrush(&pal.muted, None),
                self.rt.CreateSolidColorBrush(&pal.card_bg, None),
                self.rt.CreateSolidColorBrush(&pal.hover_bg, None),
                self.rt.CreateSolidColorBrush(&pal.border, None),
                self.rt.CreateSolidColorBrush(&pal.specular_top, None),
                self.rt.CreateSolidColorBrush(&pal.accent, None),
                self.rt.CreateSolidColorBrush(&pal.accent_fg, None),
                self.rt.CreateSolidColorBrush(&pal.switch_off, None),
                self.rt.CreateSolidColorBrush(&pal.footer_bg, None),
            )
            else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            // 1px outer glass rim + top specular sheen
            let outer = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: RADIUS_SM,
                radiusY: RADIUS_SM,
            };
            self.rt.DrawRoundedRectangle(&outer, &border_b, 1.0, None);
            self.rt.DrawLine(
                D2D_POINT_2F { x: 10.0, y: 0.5 },
                D2D_POINT_2F { x: w - 10.0, y: 0.5 },
                &spec_b,
                1.0,
                None,
            );

            let inner_w = w - PAD * 2.0;
            let mut y = PAD;

            // ─── 1. Media Control Card (Arke/Liquid Glass sibling of screenshot) ───
            let media_h = 104.0;
            let media_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: PAD,
                    top: y,
                    right: w - PAD,
                    bottom: y + media_h,
                },
                radiusX: RADIUS_MD,
                radiusY: RADIUS_MD,
            };
            self.rt.FillRoundedRectangle(&media_rr, &card_b);
            self.rt
                .DrawRoundedRectangle(&media_rr, &border_b, 1.0, None);

            // Media badge icon (accent squircle) + title
            let badge_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: PAD + 14.0,
                    top: y + 14.0,
                    right: PAD + 50.0,
                    bottom: y + 50.0,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            self.rt.FillRoundedRectangle(&badge_rr, &accent_b);
            draw_text(
                &self.rt,
                &self.icon_lg_fmt,
                "\u{E8D6}", // Audio / Music note
                badge_rr.rect,
                &accent_fg_b,
            );
            draw_text(
                &self.rt,
                &self.title_fmt,
                "Control multimedia",
                D2D_RECT_F {
                    left: PAD + 62.0,
                    top: y + 14.0,
                    right: w - PAD - 12.0,
                    bottom: y + 34.0,
                },
                &fg_b,
            );
            let media_sub = if self.vol.muted || self.vol.percent == 0 {
                "Salida silenciada · teclas globales"
            } else {
                "Navegadores, Spotify y reproductores"
            };
            draw_text(
                &self.rt,
                &self.sub_fmt,
                media_sub,
                D2D_RECT_F {
                    left: PAD + 62.0,
                    top: y + 34.0,
                    right: w - PAD - 12.0,
                    bottom: y + 50.0,
                },
                &muted_b,
            );

            // Transport buttons row: Prev · Play/Pause · Next
            let btn_w = 54.0_f32;
            let btn_h = 34.0_f32;
            let btn_gap = 12.0_f32;
            let total_bw = btn_w * 3.0 + btn_gap * 2.0;
            let bx0 = (w - total_bw) * 0.5;
            let by0 = y + 60.0;
            let btns = [
                ("\u{E892}", QsHit::MediaPrev, false),      // Previous
                ("\u{E768}", QsHit::MediaPlayPause, true),  // Play/Pause
                ("\u{E893}", QsHit::MediaNext, false),      // Next
            ];
            for (i, (glyph, hit, primary)) in btns.iter().enumerate() {
                let bx = bx0 + i as f32 * (btn_w + btn_gap);
                let br = D2D_RECT_F {
                    left: bx,
                    top: by0,
                    right: bx + btn_w,
                    bottom: by0 + btn_h,
                };
                self.zones.push((br, *hit));
                let is_hov = self.hovered == Some(*hit);
                let brr = D2D1_ROUNDED_RECT {
                    rect: br,
                    radiusX: RADIUS_SM,
                    radiusY: RADIUS_SM,
                };
                if *primary {
                    self.rt
                        .FillRoundedRectangle(&brr, if is_hov { &accent_b } else { &hover_b });
                    self.rt
                        .DrawRoundedRectangle(&brr, if is_hov { &accent_b } else { &border_b }, 1.0, None);
                } else if is_hov {
                    self.rt.FillRoundedRectangle(&brr, &hover_b);
                }
                draw_text(
                    &self.rt,
                    &self.icon_fmt,
                    glyph,
                    br,
                    if *primary && is_hov { &accent_fg_b } else { &fg_b },
                );
            }
            y += media_h + CARD_GAP;

            // ─── 2. Quick Toggles 3×2 Grid ───
            let col_gap = SPACE_SM;
            let tile_w = (inner_w - col_gap * 2.0) / 3.0;
            let pill_h = 42.0_f32;
            let tile_step_y = 66.0_f32;

            for (idx, def) in TILES.iter().enumerate() {
                let col = idx % 3;
                let row = idx / 3;
                let tx = PAD + col as f32 * (tile_w + col_gap);
                let ty = y + row as f32 * tile_step_y;
                let pill_r = D2D_RECT_F {
                    left: tx,
                    top: ty,
                    right: tx + tile_w,
                    bottom: ty + pill_h,
                };
                let full_r = D2D_RECT_F {
                    left: tx,
                    top: ty,
                    right: tx + tile_w,
                    bottom: ty + pill_h + 20.0,
                };
                let hit = QsHit::Tile(idx);
                self.zones.push((full_r, hit));
                let is_hov = self.hovered == Some(hit);
                let is_active = idx == 0 && self.net == NetworkState::Connected;

                let prr = D2D1_ROUNDED_RECT {
                    rect: pill_r,
                    radiusX: RADIUS_SM + 2.0,
                    radiusY: RADIUS_SM + 2.0,
                };
                self.rt.FillRoundedRectangle(
                    &prr,
                    if is_active {
                        &accent_b
                    } else if is_hov {
                        &hover_b
                    } else {
                        &card_b
                    },
                );
                self.rt.DrawRoundedRectangle(
                    &prr,
                    if is_active { &accent_b } else { &border_b },
                    1.0,
                    None,
                );
                let glyph = if idx == 0 && self.net == NetworkState::Disconnected {
                    "\u{E701}"
                } else {
                    def.glyph
                };
                draw_text(
                    &self.rt,
                    &self.icon_lg_fmt,
                    glyph,
                    pill_r,
                    if is_active {
                        &accent_fg_b
                    } else if idx == 0 {
                        &muted_b
                    } else {
                        &fg_b
                    },
                );
                if idx == 0 && self.net == NetworkState::Disconnected {
                    let cx = (pill_r.left + pill_r.right) * 0.5;
                    let cy = (pill_r.top + pill_r.bottom) * 0.5;
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: cx - 7.0, y: cy + 6.0 },
                        D2D_POINT_2F { x: cx + 7.0, y: cy - 6.0 },
                        &muted_b,
                        1.5,
                        None,
                    );
                }

                let lbl_text = if idx == 0 {
                    if self.net == NetworkState::Connected {
                        "Conectado"
                    } else {
                        "Sin red"
                    }
                } else {
                    def.label
                };
                draw_text(
                    &self.rt,
                    &self.tile_lbl_fmt,
                    lbl_text,
                    D2D_RECT_F {
                        left: tx - 2.0,
                        top: ty + pill_h + 2.0,
                        right: tx + tile_w + 2.0,
                        bottom: ty + pill_h + 20.0,
                    },
                    if is_active || is_hov { &fg_b } else { &muted_b },
                );
            }
            y += tile_step_y * 2.0 + 4.0;

            // ─── 3. Volume Slider + Display Settings Row ───
            let ctrl_h = 84.0_f32;
            let ctrl_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: PAD,
                    top: y,
                    right: w - PAD,
                    bottom: y + ctrl_h,
                },
                radiusX: RADIUS_MD,
                radiusY: RADIUS_MD,
            };
            self.rt.FillRoundedRectangle(&ctrl_rr, &card_b);
            self.rt
                .DrawRoundedRectangle(&ctrl_rr, &border_b, 1.0, None);

            // Volume row
            let vr_top = y + 6.0;
            let vr_bot = y + 44.0;
            let mute_r = D2D_RECT_F {
                left: PAD + 6.0,
                top: vr_top,
                right: PAD + 38.0,
                bottom: vr_bot,
            };
            self.zones.push((mute_r, QsHit::MuteBtn));
            if self.hovered == Some(QsHit::MuteBtn) {
                let mrr = D2D1_ROUNDED_RECT {
                    rect: mute_r,
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                self.rt.FillRoundedRectangle(&mrr, &hover_b);
            }
            let vol_glyph = if self.vol.muted || self.vol.percent == 0 {
                "\u{E74F}"
            } else if self.vol.percent < 33 {
                "\u{E993}"
            } else if self.vol.percent < 66 {
                "\u{E994}"
            } else {
                "\u{E995}"
            };
            draw_text(&self.rt, &self.icon_fmt, vol_glyph, mute_r, &fg_b);

            let snd_btn_r = D2D_RECT_F {
                left: w - PAD - 36.0,
                top: vr_top,
                right: w - PAD - 6.0,
                bottom: vr_bot,
            };
            self.zones.push((snd_btn_r, QsHit::SoundSettings));
            if self.hovered == Some(QsHit::SoundSettings) {
                let srr = D2D1_ROUNDED_RECT {
                    rect: snd_btn_r,
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                self.rt.FillRoundedRectangle(&srr, &hover_b);
            }
            draw_text(&self.rt, &self.icon_fmt, "\u{E7F3}", snd_btn_r, &muted_b);

            let track_left = PAD + 46.0;
            let track_right = w - PAD - 84.0;
            let track_cy = (vr_top + vr_bot) * 0.5;
            let track_h = 5.0_f32;
            self.vol_track = Some(D2D_RECT_F {
                left: track_left,
                top: vr_top,
                right: track_right,
                bottom: vr_bot,
            });
            let t_bg = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: track_left,
                    top: track_cy - track_h * 0.5,
                    right: track_right,
                    bottom: track_cy + track_h * 0.5,
                },
                radiusX: 2.5,
                radiusY: 2.5,
            };
            self.rt.FillRoundedRectangle(&t_bg, &track_b);
            let frac = if self.vol.muted {
                0.0
            } else {
                (self.vol.percent.min(100) as f32) / 100.0
            };
            let thumb_x = track_left + frac * (track_right - track_left);
            if thumb_x > track_left + 1.0 {
                let t_fill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: track_left,
                        top: track_cy - track_h * 0.5,
                        right: thumb_x,
                        bottom: track_cy + track_h * 0.5,
                    },
                    radiusX: 2.5,
                    radiusY: 2.5,
                };
                self.rt.FillRoundedRectangle(&t_fill, &accent_b);
            }
            let tr = if self.dragging_vol { 8.5 } else { 7.5 };
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: thumb_x, y: track_cy },
                    radiusX: tr,
                    radiusY: tr,
                },
                &accent_b,
            );
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: thumb_x, y: track_cy },
                    radiusX: tr - 2.5,
                    radiusY: tr - 2.5,
                },
                &accent_fg_b,
            );

            let pct_lbl = if self.vol.muted {
                "Sil.".to_string()
            } else {
                format!("{}%", self.vol.percent)
            };
            draw_text(
                &self.rt,
                &self.pct_fmt,
                &pct_lbl,
                D2D_RECT_F {
                    left: track_right + 6.0,
                    top: vr_top,
                    right: w - PAD - 42.0,
                    bottom: vr_bot,
                },
                &muted_b,
            );

            // Divider inside control card
            let div_y = y + 48.0;
            self.rt.DrawLine(
                D2D_POINT_2F { x: PAD + 12.0, y: div_y },
                D2D_POINT_2F { x: w - PAD - 12.0, y: div_y },
                &border_b,
                1.0,
                None,
            );

            // Brightness slider row (matches Volume slider 1:1; chevron opens ms-settings:display)
            let br_top = div_y + 4.0;
            let br_bot = y + ctrl_h - 6.0;
            let br_icon_r = D2D_RECT_F {
                left: PAD + 6.0,
                top: br_top,
                right: PAD + 38.0,
                bottom: br_bot,
            };
            let br_open_r = D2D_RECT_F {
                left: w - PAD - 36.0,
                top: br_top,
                right: w - PAD - 6.0,
                bottom: br_bot,
            };
            self.zones.push((br_open_r, QsHit::DisplayRow));
            if self.hovered == Some(QsHit::DisplayRow) {
                let drr = D2D1_ROUNDED_RECT {
                    rect: br_open_r,
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                self.rt.FillRoundedRectangle(&drr, &hover_b);
            }
            draw_text(
                &self.rt,
                &self.icon_fmt,
                "\u{E706}",
                br_icon_r,
                if self.brightness_supported { &fg_b } else { &muted_b },
            );
            draw_text(&self.rt, &self.icon_fmt, "\u{E76C}", br_open_r, &muted_b);

            let b_cy = (br_top + br_bot) * 0.5;
            self.bright_track = if self.brightness_supported {
                Some(D2D_RECT_F {
                    left: track_left,
                    top: br_top,
                    right: track_right,
                    bottom: br_bot,
                })
            } else {
                None
            };
            let b_bg = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: track_left,
                    top: b_cy - track_h * 0.5,
                    right: track_right,
                    bottom: b_cy + track_h * 0.5,
                },
                radiusX: 2.5,
                radiusY: 2.5,
            };
            self.rt.FillRoundedRectangle(&b_bg, &track_b);
            if self.brightness_supported {
                let b_frac = (self.brightness.min(100) as f32) / 100.0;
                let b_thumb_x = track_left + b_frac * (track_right - track_left);
                if b_thumb_x > track_left + 1.0 {
                    let b_fill = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: track_left,
                            top: b_cy - track_h * 0.5,
                            right: b_thumb_x,
                            bottom: b_cy + track_h * 0.5,
                        },
                        radiusX: 2.5,
                        radiusY: 2.5,
                    };
                    self.rt.FillRoundedRectangle(&b_fill, &accent_b);
                }
                let b_tr = if self.dragging_bright { 8.5 } else { 7.5 };
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: b_thumb_x,
                            y: b_cy,
                        },
                        radiusX: b_tr,
                        radiusY: b_tr,
                    },
                    &accent_b,
                );
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: b_thumb_x,
                            y: b_cy,
                        },
                        radiusX: b_tr - 2.5,
                        radiusY: b_tr - 2.5,
                    },
                    &accent_fg_b,
                );
            }
            let b_pct_lbl = if self.brightness_supported {
                format!("{}%", self.brightness)
            } else {
                "N/D".to_string()
            };
            draw_text(
                &self.rt,
                &self.pct_fmt,
                &b_pct_lbl,
                D2D_RECT_F {
                    left: track_right + 6.0,
                    top: br_top,
                    right: w - PAD - 42.0,
                    bottom: br_bot,
                },
                &muted_b,
            );

            // ─── 4. Footer (Battery pill + TinyBar Settings + Windows Settings) ───
            let footer_y = h - FOOTER_H;
            self.rt.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: footer_y,
                    right: w,
                    bottom: h,
                },
                &footer_b,
            );
            self.rt.DrawLine(
                D2D_POINT_2F { x: 0.0, y: footer_y },
                D2D_POINT_2F { x: w, y: footer_y },
                &border_b,
                1.0,
                None,
            );

            if let Some(bat) = self.battery {
                let bat_r = D2D_RECT_F {
                    left: PAD,
                    top: footer_y + 7.0,
                    right: PAD + 148.0,
                    bottom: h - 7.0,
                };
                self.zones.push((bat_r, QsHit::BatteryBtn));
                if self.hovered == Some(QsHit::BatteryBtn) {
                    let brr = D2D1_ROUNDED_RECT {
                        rect: bat_r,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&brr, &hover_b);
                }
                let bglyph = if bat.charging {
                    "\u{E945}"
                } else if bat.percent >= 80 {
                    "\u{E83F}"
                } else if bat.percent >= 50 {
                    "\u{E856}"
                } else if bat.percent >= 20 {
                    "\u{E853}"
                } else {
                    "\u{E850}"
                };
                draw_text(
                    &self.rt,
                    &self.icon_fmt,
                    bglyph,
                    D2D_RECT_F {
                        left: bat_r.left + 6.0,
                        right: bat_r.left + 26.0,
                        ..bat_r
                    },
                    if bat.charging { &accent_b } else { &fg_b },
                );
                let blbl = if bat.charging {
                    format!("{}% · Cargando", bat.percent)
                } else {
                    format!("{}% batería", bat.percent)
                };
                draw_text(
                    &self.rt,
                    &self.sub_fmt,
                    &blbl,
                    D2D_RECT_F {
                        left: bat_r.left + 28.0,
                        right: bat_r.right - 6.0,
                        ..bat_r
                    },
                    &fg_b,
                );
            }

            let win_r = D2D_RECT_F {
                left: w - PAD - 32.0,
                top: footer_y + 6.0,
                right: w - PAD,
                bottom: h - 6.0,
            };
            let tb_r = D2D_RECT_F {
                left: win_r.left - 36.0,
                top: footer_y + 6.0,
                right: win_r.left - 4.0,
                bottom: h - 6.0,
            };
            self.zones.push((tb_r, QsHit::TinyBarSettings));
            self.zones.push((win_r, QsHit::WinSettings));
            for (rect, hit, glyph) in [
                (tb_r, QsHit::TinyBarSettings, "\u{E713}"), // Settings (TinyBar)
                (win_r, QsHit::WinSettings, "\u{E770}"),    // PC / Windows Settings
            ] {
                if self.hovered == Some(hit) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hover_b);
                }
                draw_text(&self.rt, &self.icon_fmt, glyph, rect, &muted_b);
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }
}

unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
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

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe fn hide_qs_window(hwnd: HWND, record_deactivate: bool) {
    let _ = KillTimer(hwnd, TIMER_QS_ANIM);
    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.programmatic_hide = true;
            }
        }
    });
    let _ = ShowWindow(hwnd, SW_HIDE);
    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.programmatic_hide = false;
                st.dragging_vol = false;
                st.dragging_bright = false;
                st.hovered = None;
                st.pressed = None;
                st.tracking_mouse = false;
                st.last_deactivated = if record_deactivate {
                    Some(Instant::now())
                } else {
                    None
                };
                let _ = st.rt.Resize(&D2D_SIZE_U {
                    width: 1,
                    height: 1,
                });
            }
        }
    });
}

unsafe extern "system" fn qs_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_BRIGHTNESS_READY => {
            if (lparam.0 as u64) != system_info::brightness_generation() {
                return LRESULT(0);
            }
            let raw = wparam.0;
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if raw == system_info::BRIGHTNESS_UNSUPPORTED_WPARAM {
                            if st.brightness_supported {
                                st.brightness_supported = false;
                                st.dragging_bright = false;
                                if IsWindowVisible(st.hwnd).as_bool() {
                                    st.request_paint();
                                }
                            }
                        } else {
                            let pct = (raw as u8).min(100);
                            let changed = !st.brightness_supported
                                || (!st.dragging_bright && st.brightness != pct);
                            st.brightness_supported = true;
                            if !st.dragging_bright {
                                st.brightness = pct;
                            }
                            if changed && IsWindowVisible(st.hwnd).as_bool() {
                                st.request_paint();
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as f32).max(96.0);
            let suggested = if lparam.0 != 0 {
                Some(*(lparam.0 as *const windows::Win32::Foundation::RECT))
            } else {
                None
            };
            let mut pos_cmd: Option<(i32, i32, i32, i32)> = None;
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = new_dpi / 96.0;
                        let px_w = (QS_W * sc).round().max(1.0) as i32;
                        let px_h = (QS_H * sc).round().max(1.0) as i32;
                        st.dpi = new_dpi;
                        st.px_w = px_w as u32;
                        st.px_h = px_h as u32;
                        st.rt.SetDpi(new_dpi, new_dpi);
                        let _ = st.rt.Resize(&D2D_SIZE_U {
                            width: st.px_w,
                            height: st.px_h,
                        });
                        if let Some(rc) = suggested {
                            st.target_x = rc.left;
                            st.target_y = rc.top;
                        }
                        pos_cmd = Some((st.target_x, st.target_y, px_w, px_h));
                    }
                }
            });
            if let Some((x, y, w, h)) = pos_cmd {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_QS_ANIM {
                let mut pos_cmd: Option<(HWND, i32, i32, bool)> = None;
                QS_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            let elapsed = st.anim_start.elapsed().as_secs_f32();
                            let t = (elapsed / 0.135).clamp(0.0, 1.0);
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
                        let _ = KillTimer(h, TIMER_QS_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == WA_INACTIVE as usize {
                let mut hide_now = false;
                let mut was_dragging = false;
                QS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.opening || st.programmatic_hide {
                                return;
                            }
                            was_dragging = st.dragging_vol || st.dragging_bright;
                            st.dragging_vol = false;
                            st.dragging_bright = false;
                            hide_now = true;
                        }
                    }
                });
                if was_dragging {
                    let _ = ReleaseCapture();
                }
                if hide_now {
                    hide_qs_window(hwnd, true);
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                hide();
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut set_vol: Option<u8> = None;
            let mut set_bright: Option<u8> = None;
            QS_STATE.with(|cell| {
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
                        let dx = px / sc;
                        let dy = py / sc;
                        if st.dragging_vol {
                            if let Some(r) = st.vol_track {
                                let frac = ((dx - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
                                let pct = (frac * 100.0).round() as u8;
                                let next_muted = if pct > 0 { false } else { st.vol.muted };
                                if pct != st.vol.percent || next_muted != st.vol.muted {
                                    st.vol.percent = pct;
                                    st.vol.muted = next_muted;
                                    set_vol = Some(pct);
                                    st.request_paint();
                                }
                            }
                            return;
                        }
                        if st.dragging_bright {
                            if let Some(r) = st.bright_track {
                                let frac = ((dx - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
                                let pct = (frac * 100.0).round() as u8;
                                if pct != st.brightness {
                                    st.brightness = pct;
                                    set_bright = Some(pct);
                                    st.request_paint();
                                }
                            }
                            return;
                        }
                        let next = st.hit_test(dx, dy);
                        if next != st.hovered {
                            st.hovered = next;
                            st.request_paint();
                        }
                    }
                }
            });
            if let Some(p) = set_vol {
                system_info::set_volume_percent(p);
            }
            if let Some(b) = set_bright {
                system_info::set_brightness_percent(b);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            QS_STATE.with(|cell| {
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
        WM_CAPTURECHANGED => {
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.dragging_vol || st.dragging_bright {
                            st.dragging_vol = false;
                            st.dragging_bright = false;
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
            let mut captured = false;
            let mut set_vol: Option<u8> = None;
            let mut set_bright: Option<u8> = None;
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let dx = px / sc;
                        let dy = py / sc;
                        if st.vol.available {
                            if let Some(r) = st.vol_track {
                                // Keep strictly right of MuteBtn (right = PAD + 38.0) so clicking Mute never grabs slider
                                if dx >= (r.left - 6.0).max(PAD + 39.0)
                                    && dx <= r.right + 10.0
                                    && dy >= r.top - 4.0
                                    && dy <= r.bottom + 4.0
                                {
                                    st.dragging_vol = true;
                                    st.hovered = None;
                                    captured = true;
                                    let frac = ((dx - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
                                    let pct = (frac * 100.0).round() as u8;
                                    st.vol.percent = pct;
                                    if pct > 0 {
                                        st.vol.muted = false;
                                    }
                                    set_vol = Some(pct);
                                    st.request_paint();
                                }
                            }
                        }
                        if !captured && st.brightness_supported {
                            if let Some(r) = st.bright_track {
                                if dx >= (r.left - 6.0).max(PAD + 39.0)
                                    && dx <= r.right + 10.0
                                    && dy >= r.top - 4.0
                                    && dy <= r.bottom + 4.0
                                {
                                    st.dragging_bright = true;
                                    st.hovered = None;
                                    captured = true;
                                    let frac =
                                        ((dx - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
                                    let pct = (frac * 100.0).round() as u8;
                                    st.brightness = pct;
                                    set_bright = Some(pct);
                                    st.request_paint();
                                }
                            }
                        }
                        if !captured {
                            st.pressed = st.hit_test(dx, dy);
                        } else {
                            st.pressed = None;
                        }
                    }
                }
            });
            if let Some(p) = set_vol {
                system_info::set_volume_percent(p);
            }
            if let Some(b) = set_bright {
                system_info::set_brightness_percent(b);
            }
            if captured {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut was_dragging = false;
            let mut action = QsAction::None;
            let mut owner_info: Option<(HWND, u32)> = None;
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.dragging_vol || st.dragging_bright {
                            st.dragging_vol = false;
                            st.dragging_bright = false;
                            was_dragging = true;
                            st.request_paint();
                            return;
                        }
                        let sc = st.scale();
                        let pressed = st.pressed.take();
                        if let Some(hit) = st.hit_test(px / sc, py / sc) {
                            if pressed == Some(hit) {
                                action = match hit {
                                    QsHit::MediaPrev => QsAction::MediaPrev,
                                    QsHit::MediaPlayPause => QsAction::MediaPlayPause,
                                    QsHit::MediaNext => QsAction::MediaNext,
                                    QsHit::MuteBtn => QsAction::ToggleMute,
                                    QsHit::Tile(i) => TILES
                                        .get(i)
                                        .map(|t| QsAction::OpenUri(t.uri))
                                        .unwrap_or(QsAction::None),
                                    QsHit::SoundSettings => QsAction::OpenUri("ms-settings:sound"),
                                    QsHit::DisplayRow => QsAction::OpenUri("ms-settings:display"),
                                    QsHit::BatteryBtn => QsAction::OpenUri("ms-settings:powersleep"),
                                    QsHit::WinSettings => QsAction::OpenUri("ms-settings:"),
                                    QsHit::TinyBarSettings => {
                                        owner_info = Some((st.owner_hwnd, st.open_settings_msg));
                                        QsAction::OpenTinyBarSettings
                                    }
                                };
                            }
                        }
                    }
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            match action {
                QsAction::None => {}
                QsAction::MediaPrev => system_info::media_prev(),
                QsAction::MediaPlayPause => system_info::media_play_pause(),
                QsAction::MediaNext => system_info::media_next(),
                QsAction::ToggleMute => {
                    system_info::toggle_volume_mute();
                    let vol = system_info::get_volume_state();
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.vol = vol;
                                st.request_paint();
                            }
                        }
                    });
                }
                QsAction::OpenUri(uri) => {
                    hide();
                    system_info::open_uri(uri);
                }
                QsAction::OpenTinyBarSettings => {
                    hide();
                    if let Some((oh, msg)) = owner_info {
                        if !oh.is_invalid() {
                            let _ = PostMessageW(oh, msg, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_init(
    owner_hwnd: HWND,
    open_settings_msg: u32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
) {
    let already = QS_STATE.with(|c| c.borrow().is_some());
    if already {
        return;
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyQuickSettingsClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(qs_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name,
            w!("TinyQuick"),
            WS_POPUP,
            0,
            0,
            QS_W as i32,
            QS_H as i32,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        backdrop::apply_backdrop(hwnd, material, BarMode::Floating, dark, glass_opacity);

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
                width: (QS_W * (dpi / 96.0)).round() as u32,
                height: (QS_H * (dpi / 96.0)).round() as u32,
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

        let make_fmt = |family, weight, size, align| -> Option<IDWriteTextFormat> {
            let fmt = dwrite
                .CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )
                .ok()?;
            let _ = fmt.SetTextAlignment(align);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            apply_ellipsis_trimming(&dwrite, &fmt);
            Some(fmt)
        };

        let (
            Some(title_fmt),
            Some(sub_fmt),
            Some(tile_lbl_fmt),
            Some(pct_fmt),
            Some(icon_fmt),
            Some(icon_lg_fmt),
        ) = (
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                13.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_NORMAL,
                11.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                11.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                11.0,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            ),
            make_fmt(
                w!("Segoe Fluent Icons"),
                DWRITE_FONT_WEIGHT_NORMAL,
                14.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
            make_fmt(
                w!("Segoe Fluent Icons"),
                DWRITE_FONT_WEIGHT_NORMAL,
                17.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
        )
        else {
            let _ = DestroyWindow(hwnd);
            return;
        };

        QS_STATE.with(|cell| {
            *cell.borrow_mut() = Some(QsState {
                hwnd,
                owner_hwnd,
                open_settings_msg,
                dpi,
                material,
                accent,
                glass_opacity,
                dark,
                vol: VolumeState::default(),
                brightness: system_info::get_brightness_percent().unwrap_or(100),
                brightness_supported: system_info::is_brightness_supported() != Some(false),
                net: NetworkState::Connected,
                battery: None,
                hovered: None,
                pressed: None,
                dragging_vol: false,
                dragging_bright: false,
                tracking_mouse: false,
                opening: false,
                programmatic_hide: false,
                anim_start: Instant::now(),
                last_deactivated: None,
                target_x: 0,
                target_y: 0,
                slide_px: 12,
                px_w: (QS_W * (dpi / 96.0)).round() as u32,
                px_h: (QS_H * (dpi / 96.0)).round() as u32,
                d2d,
                _dwrite: dwrite,
                rt,
                title_fmt,
                sub_fmt,
                tile_lbl_fmt,
                pct_fmt,
                icon_fmt,
                icon_lg_fmt,
                zones: Vec::new(),
                vol_track: None,
                bright_track: None,
            });
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub fn toggle(
    owner_hwnd: HWND,
    open_settings_msg: u32,
    anchor_x: i32,
    bar_top_y: i32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    sys: &SystemSnapshot,
) {
    ensure_init(
        owner_hwnd,
        open_settings_msg,
        material,
        accent,
        glass_opacity,
        dark,
    );

    let mut hide_hwnd: Option<HWND> = None;
    let mut show_cmd: Option<(HWND, i32, i32, i32, i32, i32)> = None;

    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                unsafe {
                    if IsWindowVisible(st.hwnd).as_bool() {
                        st.last_deactivated = None;
                        let _ = KillTimer(st.hwnd, TIMER_QS_ANIM);
                        hide_hwnd = Some(st.hwnd);
                        return;
                    }
                    if st
                        .last_deactivated
                        .take()
                        .is_some_and(|t| t.elapsed().as_millis() < 300)
                    {
                        return;
                    }
                    st.owner_hwnd = owner_hwnd;
                    st.open_settings_msg = open_settings_msg;
                    st.material = material;
                    st.accent = accent;
                    st.glass_opacity = glass_opacity;
                    st.dark = dark;
                    // Read fresh volume & battery immediately on open (avoid up to 2s cached lag)
                    let live_vol = system_info::get_volume_state();
                    st.vol = if live_vol.available { live_vol } else { sys.volume };
                    st.brightness_supported = system_info::is_brightness_supported() != Some(false);
                    if let Some(b) = system_info::get_brightness_percent() {
                        st.brightness = b;
                    }
                    system_info::refresh_brightness_async_notify(
                        Some(st.hwnd),
                        WM_BRIGHTNESS_READY,
                    );
                    st.net = sys.network;
                    st.battery = system_info::get_battery_state().or(sys.battery);
                    st.hovered = None;
                    st.pressed = None;
                    st.tracking_mouse = false;
                    st.dragging_vol = false;
                    st.dragging_bright = false;

                    let dpi = taskbar_native::monitor_dpi_at(anchor_x, bar_top_y);
                    let sc = dpi / 96.0;
                    let px_w = (QS_W * sc).round() as i32;
                    let px_h = (QS_H * sc).round() as i32;

                    st.dpi = dpi;
                    st.px_w = px_w.max(1) as u32;
                    st.px_h = px_h.max(1) as u32;
                    st.rt.SetDpi(dpi, dpi);
                    let _ = st.rt.Resize(&D2D_SIZE_U {
                        width: px_w.max(1) as u32,
                        height: px_h.max(1) as u32,
                    });
                    backdrop::apply_backdrop(
                        st.hwnd,
                        material,
                        BarMode::Floating,
                        dark,
                        glass_opacity,
                    );

                    let mon = taskbar_native::monitor_rect_at(anchor_x, bar_top_y);
                    let margin = (8.0 * sc).round() as i32;
                    let gap = (8.0 * sc).round() as i32;
                    let x = (mon.right - px_w - margin)
                        .clamp(mon.left + margin, (mon.right - px_w - margin).max(mon.left + margin));
                    let y = (bar_top_y - px_h - gap)
                        .clamp(mon.top + margin, (mon.bottom - px_h - margin).max(mon.top + margin));
                    let slide_px = (12.0 * sc).round() as i32;

                    st.target_x = x;
                    st.target_y = y;
                    st.slide_px = slide_px;
                    st.anim_start = Instant::now();
                    st.opening = true;
                    show_cmd = Some((st.hwnd, x, y + slide_px, px_w, px_h, slide_px));
                }
            }
        }
    });

    if let Some(h) = hide_hwnd {
        unsafe {
            hide_qs_window(h, false);
        }
        return;
    }
    if let Some((h, x, start_y, px_w, px_h, _)) = show_cmd {
        unsafe {
            let _ = SetWindowPos(h, HWND_TOPMOST, x, start_y, px_w, px_h, SWP_SHOWWINDOW);
            taskbar_native::activate_popup(h);
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.opening = false;
                    }
                }
            });
            let _ = InvalidateRect(h, None, false);
            SetTimer(h, TIMER_QS_ANIM, 8, None);
        }
    }
}

pub fn hide() {
    let mut hide_hwnd: Option<HWND> = None;
    let mut was_dragging = false;
    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                was_dragging = st.dragging_vol || st.dragging_bright;
                st.dragging_vol = false;
                st.dragging_bright = false;
                st.hovered = None;
                st.pressed = None;
                st.last_deactivated = None;
                unsafe {
                    let _ = KillTimer(st.hwnd, TIMER_QS_ANIM);
                    if IsWindowVisible(st.hwnd).as_bool() {
                        hide_hwnd = Some(st.hwnd);
                    }
                }
            }
        }
    });
    if was_dragging {
        unsafe {
            let _ = ReleaseCapture();
        }
    }
    if let Some(h) = hide_hwnd {
        unsafe {
            hide_qs_window(h, false);
        }
    }
}

/// Pushes live volume/network/battery updates from the taskbar poll into Quick Settings while open.
pub fn sync_snapshot(sys: &SystemSnapshot) {
    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                if !unsafe { IsWindowVisible(st.hwnd).as_bool() } {
                    return;
                }
                let mut changed = false;
                if !st.dragging_vol && st.vol != sys.volume {
                    st.vol = sys.volume;
                    changed = true;
                }
                if st.net != sys.network {
                    st.net = sys.network;
                    changed = true;
                }
                if st.battery != sys.battery {
                    st.battery = sys.battery;
                    changed = true;
                }
                if changed {
                    st.request_paint();
                }
            }
        }
    });
}

pub fn is_open() -> bool {
    QS_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                return unsafe { IsWindowVisible(st.hwnd).as_bool() };
            }
        }
        false
    })
}

pub fn sync_theme(material: BackdropMaterial, accent: AccentPreset, glass_opacity: u8, dark: bool) {
    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.material = material;
                st.accent = accent;
                st.glass_opacity = glass_opacity;
                st.dark = dark;
                unsafe {
                    if IsWindowVisible(st.hwnd).as_bool() {
                        backdrop::apply_backdrop(
                            st.hwnd,
                            material,
                            BarMode::Floating,
                            dark,
                            glass_opacity,
                        );
                        st.request_paint();
                    }
                }
            }
        }
    });
}
