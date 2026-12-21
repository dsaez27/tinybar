use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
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
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_BACK, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON,
    VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetTimer,
    SetWindowPos, SetWindowsHookExW, ShowWindow, SystemParametersInfoW, UnhookWindowsHookEx,
    CS_HREDRAW, CS_VREDRAW, HHOOK, HWND_TOPMOST, IDC_ARROW, MSLLHOOKSTRUCT,
    SPI_GETACTIVEWINDOWTRACKING, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WA_INACTIVE, WH_MOUSE_LL, WM_ACTIVATE,
    WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE,
    WM_PAINT, WM_RBUTTONDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode};
use crate::qs_backend::{self, BtDevice, PowerPlan, WifiNetwork};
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
const WM_WIFI_READY: u32 = 0x8000 + 82;
const WM_WIFI_CONNECT_DONE: u32 = 0x8000 + 83;
const WM_BT_READY: u32 = 0x8000 + 84;
const WM_POWER_READY: u32 = 0x8000 + 85;
const QS_W: f32 = 340.0;
const QS_H: f32 = 412.0;
const TIMER_QS_ANIM: usize = 31;
const PAD: f32 = 14.0;
const CARD_GAP: f32 = 10.0;
const FOOTER_H: f32 = 44.0;

static PENDING_WIFI: Mutex<Option<Vec<WifiNetwork>>> = Mutex::new(None);
static PENDING_WIFI_STATUS: Mutex<Option<(String, bool, Option<String>)>> = Mutex::new(None);
static PENDING_BT: Mutex<Option<Vec<BtDevice>>> = Mutex::new(None);
static PENDING_POWER: Mutex<Option<Vec<PowerPlan>>> = Mutex::new(None);
static WIFI_SCAN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum QsPage {
    Main,
    Wifi,
    Bluetooth,
    Power,
    Airplane,
    Accessibility,
    NightLight,
    Audio,
}

impl QsPage {
    fn title(self) -> &'static str {
        match self {
            Self::Main => "",
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
            Self::Power => "Ahorro de energía",
            Self::Airplane => "Modo avión",
            Self::Accessibility => "Accesibilidad",
            Self::NightLight => "Luz nocturna",
            Self::Audio => "Salida de sonido",
        }
    }

    fn settings_uri(self) -> &'static str {
        match self {
            Self::Main => "ms-settings:",
            Self::Wifi => "ms-settings:network-wifi",
            Self::Bluetooth => "ms-settings:bluetooth",
            Self::Power => "ms-settings:batterysaver",
            Self::Airplane => "ms-settings:network-airplanemode",
            Self::Accessibility => "ms-settings:easeofaccess",
            Self::NightLight => "ms-settings:nightlight",
            Self::Audio => "ms-settings:sound",
        }
    }

    fn more_label(self) -> &'static str {
        match self {
            Self::Wifi => "Más opciones de Wi-Fi",
            Self::Bluetooth => "Más opciones de Bluetooth",
            Self::Power => "Más opciones de energía",
            Self::Airplane => "Abrir configuración de Modo avión",
            Self::Accessibility => "Más opciones de accesibilidad",
            Self::NightLight => "Abrir configuración de Luz nocturna",
            Self::Audio => "Más opciones de sonido",
            Self::Main => "",
        }
    }
}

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
    BackBtn,
    RefreshBtn,
    WifiItem(usize),
    WifiDisconnect,
    WifiForget(usize),
    WifiPwToggleShow,
    WifiPwConnect,
    WifiPwCancel,
    PowerItem(usize),
    AccessItem(usize),
    SubpageOpenSettings,
    AudioToggleMute,
}

enum QsAction {
    None,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    ToggleMute,
    OpenPage(QsPage),
    RefreshPage,
    ClickWifi(usize),
    DisconnectWifi,
    ForgetWifi(usize),
    TogglePwShow,
    SubmitWifiPassword,
    CancelWifiPassword,
    SelectPowerPlan(usize),
    RunAccessItem(usize),
    OpenUri(&'static str),
    OpenTinyBarSettings,
}

const ACCESS_ITEMS: [(&str, &str, &str, &str); 6] = [
    ("\u{E71E}", "Lupa", "Ampliar la pantalla", "magnify.exe"),
    ("\u{E765}", "Teclado en pantalla", "Teclado virtual táctil", "osk.exe"),
    ("\u{E767}", "Narrador", "Lector de pantalla integrado", "narrator.exe"),
    ("\u{E7F0}", "Subtítulos en directo", "Transcriptor automático de audio", "LiveCaptions.exe"),
    ("\u{E790}", "Filtros de color", "Daltonismo y alto contraste visual", "ms-settings:easeofaccess-colorfilter"),
    ("\u{E706}", "Temas de contraste", "Ajustar contraste alto del sistema", "ms-settings:easeofaccess-highcontrast"),
];

struct TileDef {
    glyph: &'static str,
    label: &'static str,
}

const TILES: [TileDef; 6] = [
    TileDef {
        glyph: "\u{E701}", // Wifi / Network
        label: "Red",
    },
    TileDef {
        glyph: "\u{E702}", // Bluetooth
        label: "Bluetooth",
    },
    TileDef {
        glyph: "\u{E83F}", // Battery / Energy Saver
        label: "Ahorro",
    },
    TileDef {
        glyph: "\u{E709}", // Airplane
        label: "Modo avión",
    },
    TileDef {
        glyph: "\u{E776}", // Accessibility
        label: "Accesibilidad",
    },
    TileDef {
        glyph: "\u{E708}", // Night light / Quiet hours
        label: "Luz nocturna",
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
    focus_idx: Option<usize>,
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
    list_title_fmt: IDWriteTextFormat,
    btn_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    icon_lg_fmt: IDWriteTextFormat,
    zones: Vec<(D2D_RECT_F, QsHit)>,
    vol_track: Option<D2D_RECT_F>,
    bright_track: Option<D2D_RECT_F>,
    page: QsPage,
    scroll_idx: usize,
    wifi_loading: bool,
    wifi_ssid: Option<String>,
    wifi_networks: Vec<WifiNetwork>,
    wifi_pw_target: Option<String>,
    wifi_pw_text: String,
    wifi_pw_show: bool,
    wifi_status: Option<String>,
    bt_loading: bool,
    bt_devices: Vec<BtDevice>,
    power_loading: bool,
    power_plans: Vec<PowerPlan>,
}

thread_local! {
    static QS_STATE: RefCell<Option<QsState>> = const { RefCell::new(None) };
}

impl QsState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn hit_to_action(&self, hit: QsHit) -> (QsAction, Option<(HWND, u32)>) {
        let mut owner_info = None;
        let action = match hit {
            QsHit::MediaPrev => QsAction::MediaPrev,
            QsHit::MediaPlayPause => QsAction::MediaPlayPause,
            QsHit::MediaNext => QsAction::MediaNext,
            QsHit::MuteBtn | QsHit::AudioToggleMute => QsAction::ToggleMute,
            QsHit::Tile(0) => QsAction::OpenPage(QsPage::Wifi),
            QsHit::Tile(1) => QsAction::OpenPage(QsPage::Bluetooth),
            QsHit::Tile(2) => QsAction::OpenPage(QsPage::Power),
            QsHit::Tile(3) => QsAction::OpenPage(QsPage::Airplane),
            QsHit::Tile(4) => QsAction::OpenPage(QsPage::Accessibility),
            QsHit::Tile(5) => QsAction::OpenPage(QsPage::NightLight),
            QsHit::Tile(_) => QsAction::None,
            QsHit::SoundSettings => QsAction::OpenPage(QsPage::Audio),
            QsHit::DisplayRow => QsAction::OpenUri("ms-settings:display"),
            QsHit::BatteryBtn => QsAction::OpenPage(QsPage::Power),
            QsHit::WinSettings => QsAction::OpenUri("ms-settings:"),
            QsHit::TinyBarSettings => {
                owner_info = Some((self.owner_hwnd, self.open_settings_msg));
                QsAction::OpenTinyBarSettings
            }
            QsHit::BackBtn => QsAction::OpenPage(QsPage::Main),
            QsHit::RefreshBtn => QsAction::RefreshPage,
            QsHit::WifiItem(i) => QsAction::ClickWifi(i),
            QsHit::WifiDisconnect => QsAction::DisconnectWifi,
            QsHit::WifiForget(i) => QsAction::ForgetWifi(i),
            QsHit::WifiPwToggleShow => QsAction::TogglePwShow,
            QsHit::WifiPwConnect => QsAction::SubmitWifiPassword,
            QsHit::WifiPwCancel => QsAction::CancelWifiPassword,
            QsHit::PowerItem(i) => QsAction::SelectPowerPlan(i),
            QsHit::AccessItem(i) => QsAction::RunAccessItem(i),
            QsHit::SubpageOpenSettings => QsAction::OpenUri(self.page.settings_uri()),
        };
        (action, owner_info)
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
        for (r, hit) in self.zones.iter().rev() {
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

            if self.page != QsPage::Main {
                let header_h = 38.0_f32;
                let back_r = D2D_RECT_F {
                    left: PAD - 2.0,
                    top: y,
                    right: PAD + 30.0,
                    bottom: y + 32.0,
                };
                self.zones.push((back_r, QsHit::BackBtn));
                if self.hovered == Some(QsHit::BackBtn) {
                    let brr = D2D1_ROUNDED_RECT {
                        rect: back_r,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&brr, &hover_b);
                }
                draw_text(&self.rt, &self.icon_fmt, "\u{E72B}", back_r, &fg_b);
                draw_text(
                    &self.rt,
                    &self.title_fmt,
                    self.page.title(),
                    D2D_RECT_F {
                        left: PAD + 36.0,
                        top: y,
                        right: w - PAD - 36.0,
                        bottom: y + 32.0,
                    },
                    &fg_b,
                );
                if matches!(self.page, QsPage::Wifi | QsPage::Bluetooth | QsPage::Power) {
                    let ref_r = D2D_RECT_F {
                        left: w - PAD - 30.0,
                        top: y,
                        right: w - PAD + 2.0,
                        bottom: y + 32.0,
                    };
                    self.zones.push((ref_r, QsHit::RefreshBtn));
                    if self.hovered == Some(QsHit::RefreshBtn) {
                        let rrr = D2D1_ROUNDED_RECT {
                            rect: ref_r,
                            radiusX: 7.0,
                            radiusY: 7.0,
                        };
                        self.rt.FillRoundedRectangle(&rrr, &hover_b);
                    }
                    draw_text(
                        &self.rt,
                        &self.icon_fmt,
                        "\u{E72C}",
                        ref_r,
                        if self.page == QsPage::Wifi && self.wifi_loading {
                            &accent_b
                        } else {
                            &fg_b
                        },
                    );
                }
                y += header_h;

                let list_top = y;
                let has_wifi_status = self.page == QsPage::Wifi
                    && self.wifi_pw_target.is_none()
                    && self.wifi_status.is_some();
                let list_bottom = if has_wifi_status {
                    h - FOOTER_H - 60.0
                } else {
                    h - FOOTER_H - 42.0
                };

                match self.page {
                    QsPage::Wifi => {
                        if let Some(ref target_ssid) = self.wifi_pw_target {
                            let card_rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: PAD,
                                    top: list_top + 4.0,
                                    right: w - PAD,
                                    bottom: list_top + 186.0,
                                },
                                radiusX: RADIUS_MD,
                                radiusY: RADIUS_MD,
                            };
                            self.rt.FillRoundedRectangle(&card_rr, &card_b);
                            self.rt.DrawRoundedRectangle(&card_rr, &border_b, 1.0, None);
                            let heading = format!("Conectar a \"{target_ssid}\"");
                            draw_text(
                                &self.rt,
                                &self.title_fmt,
                                &heading,
                                D2D_RECT_F {
                                    left: PAD + 14.0,
                                    top: list_top + 16.0,
                                    right: w - PAD - 14.0,
                                    bottom: list_top + 38.0,
                                },
                                &fg_b,
                            );
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "Escribe la clave de seguridad de la red",
                                D2D_RECT_F {
                                    left: PAD + 14.0,
                                    top: list_top + 40.0,
                                    right: w - PAD - 14.0,
                                    bottom: list_top + 58.0,
                                },
                                &muted_b,
                            );
                            let input_r = D2D_RECT_F {
                                left: PAD + 14.0,
                                top: list_top + 68.0,
                                right: w - PAD - 14.0,
                                bottom: list_top + 104.0,
                            };
                            let input_rr = D2D1_ROUNDED_RECT {
                                rect: input_r,
                                radiusX: 7.0,
                                radiusY: 7.0,
                            };
                            self.rt.FillRoundedRectangle(&input_rr, &footer_b);
                            self.rt.DrawRoundedRectangle(&input_rr, &accent_b, 1.4, None);
                            let shown = if self.wifi_pw_show {
                                self.wifi_pw_text.clone()
                            } else {
                                "•".repeat(self.wifi_pw_text.chars().count())
                            };
                            let display = if shown.is_empty() {
                                "Contraseña…"
                            } else {
                                shown.as_str()
                            };
                            draw_text(
                                &self.rt,
                                &self.list_title_fmt,
                                display,
                                D2D_RECT_F {
                                    left: input_r.left + 10.0,
                                    top: input_r.top,
                                    right: input_r.right - 36.0,
                                    bottom: input_r.bottom,
                                },
                                if self.wifi_pw_text.is_empty() { &muted_b } else { &fg_b },
                            );
                            let eye_r = D2D_RECT_F {
                                left: input_r.right - 34.0,
                                top: input_r.top + 2.0,
                                right: input_r.right - 2.0,
                                bottom: input_r.bottom - 2.0,
                            };
                            self.zones.push((eye_r, QsHit::WifiPwToggleShow));
                            draw_text(
                                &self.rt,
                                &self.icon_fmt,
                                if self.wifi_pw_show { "\u{ED1A}" } else { "\u{E7B3}" },
                                eye_r,
                                &muted_b,
                            );
                            let btn_y = list_top + 122.0;
                            let btn_w = (inner_w - 28.0 - 8.0) * 0.5;
                            let cancel_r = D2D_RECT_F {
                                left: PAD + 14.0,
                                top: btn_y,
                                right: PAD + 14.0 + btn_w,
                                bottom: btn_y + 34.0,
                            };
                            let ok_r = D2D_RECT_F {
                                left: cancel_r.right + 8.0,
                                top: btn_y,
                                right: w - PAD - 14.0,
                                bottom: btn_y + 34.0,
                            };
                            self.zones.push((cancel_r, QsHit::WifiPwCancel));
                            self.zones.push((ok_r, QsHit::WifiPwConnect));
                            let c_rr = D2D1_ROUNDED_RECT { rect: cancel_r, radiusX: 7.0, radiusY: 7.0 };
                            self.rt.FillRoundedRectangle(
                                &c_rr,
                                if self.hovered == Some(QsHit::WifiPwCancel) { &hover_b } else { &card_b },
                            );
                            self.rt.DrawRoundedRectangle(&c_rr, &border_b, 1.0, None);
                            draw_text(&self.rt, &self.btn_fmt, "Cancelar", cancel_r, &fg_b);
                            let o_rr = D2D1_ROUNDED_RECT { rect: ok_r, radiusX: 7.0, radiusY: 7.0 };
                            self.rt.FillRoundedRectangle(&o_rr, &accent_b);
                            draw_text(&self.rt, &self.btn_fmt, "Conectar", ok_r, &accent_fg_b);
                            if let Some(ref st_msg) = self.wifi_status {
                                draw_text(
                                    &self.rt,
                                    &self.sub_fmt,
                                    st_msg,
                                    D2D_RECT_F {
                                        left: PAD + 14.0,
                                        top: btn_y + 40.0,
                                        right: w - PAD - 14.0,
                                        bottom: btn_y + 58.0,
                                    },
                                    &muted_b,
                                );
                            }
                        } else if self.wifi_loading && self.wifi_networks.is_empty() {
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "Buscando redes Wi-Fi disponibles…",
                                D2D_RECT_F {
                                    left: PAD,
                                    top: list_top + 24.0,
                                    right: w - PAD,
                                    bottom: list_top + 52.0,
                                },
                                &muted_b,
                            );
                        } else if self.wifi_networks.is_empty() {
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "No se encontraron redes Wi-Fi cercanas.",
                                D2D_RECT_F {
                                    left: PAD,
                                    top: list_top + 24.0,
                                    right: w - PAD,
                                    bottom: list_top + 52.0,
                                },
                                &muted_b,
                            );
                        } else {
                            let row_h = 46.0_f32;
                            let max_vis = ((list_bottom - list_top) / row_h).floor().max(1.0) as usize;
                            let start = self.scroll_idx.min(self.wifi_networks.len().saturating_sub(max_vis));
                            let mut ry = list_top;
                            for (offset, net) in self.wifi_networks.iter().enumerate().skip(start).take(max_vis) {
                                let rr = D2D_RECT_F {
                                    left: PAD,
                                    top: ry,
                                    right: w - PAD,
                                    bottom: ry + row_h - 4.0,
                                };
                                let hit = QsHit::WifiItem(offset);
                                self.zones.push((rr, hit));
                                let rrr = D2D1_ROUNDED_RECT { rect: rr, radiusX: 8.0, radiusY: 8.0 };
                                self.rt.FillRoundedRectangle(
                                    &rrr,
                                    if net.connected || self.hovered == Some(hit) { &hover_b } else { &card_b },
                                );
                                self.rt.DrawRoundedRectangle(
                                    &rrr,
                                    if net.connected { &accent_b } else { &border_b },
                                    1.0,
                                    None,
                                );
                                let sig_glyph = if net.signal >= 70 {
                                    "\u{E701}"
                                } else if net.signal >= 40 {
                                    "\u{E873}"
                                } else {
                                    "\u{E872}"
                                };
                                draw_text(
                                    &self.rt,
                                    &self.icon_fmt,
                                    sig_glyph,
                                    D2D_RECT_F { left: rr.left + 8.0, right: rr.left + 32.0, ..rr },
                                    if net.connected { &accent_b } else { &fg_b },
                                );
                                draw_text(
                                    &self.rt,
                                    &self.list_title_fmt,
                                    &net.ssid,
                                    D2D_RECT_F {
                                        left: rr.left + 36.0,
                                        top: rr.top + 3.0,
                                        right: if net.connected {
                                            rr.right - 92.0
                                        } else if net.saved {
                                            rr.right - 68.0
                                        } else {
                                            rr.right - 34.0
                                        },
                                        bottom: rr.top + 23.0,
                                    },
                                    &fg_b,
                                );
                                let sub = if net.connected {
                                    format!("Conectada · {}%", net.signal)
                                } else if net.saved {
                                    format!("Guardada · {}%", net.signal)
                                } else if net.secured {
                                    format!("Protegida · {}%", net.signal)
                                } else {
                                    format!("Abierta · {}%", net.signal)
                                };
                                draw_text(
                                    &self.rt,
                                    &self.sub_fmt,
                                    &sub,
                                    D2D_RECT_F {
                                        left: rr.left + 36.0,
                                        top: rr.top + 22.0,
                                        right: if net.connected {
                                            rr.right - 92.0
                                        } else if net.saved {
                                            rr.right - 68.0
                                        } else {
                                            rr.right - 34.0
                                        },
                                        bottom: rr.bottom - 2.0,
                                    },
                                    &muted_b,
                                );
                                if net.connected {
                                    let dr = D2D_RECT_F {
                                        left: rr.right - 88.0,
                                        top: rr.top + 8.0,
                                        right: rr.right - 8.0,
                                        bottom: rr.bottom - 8.0,
                                    };
                                    self.zones.push((dr, QsHit::WifiDisconnect));
                                    let drr = D2D1_ROUNDED_RECT { rect: dr, radiusX: 6.0, radiusY: 6.0 };
                                    self.rt.FillRoundedRectangle(
                                        &drr,
                                        if self.hovered == Some(QsHit::WifiDisconnect) { &hover_b } else { &footer_b },
                                    );
                                    self.rt.DrawRoundedRectangle(&drr, &border_b, 1.0, None);
                                    draw_text(&self.rt, &self.btn_fmt, "Desconectar", dr, &fg_b);
                                } else if net.saved {
                                    let fr = D2D_RECT_F {
                                        left: rr.right - 64.0,
                                        top: rr.top + 8.0,
                                        right: rr.right - 8.0,
                                        bottom: rr.bottom - 8.0,
                                    };
                                    let fhit = QsHit::WifiForget(offset);
                                    self.zones.push((fr, fhit));
                                    let frr = D2D1_ROUNDED_RECT { rect: fr, radiusX: 6.0, radiusY: 6.0 };
                                    self.rt.FillRoundedRectangle(
                                        &frr,
                                        if self.hovered == Some(fhit) { &hover_b } else { &footer_b },
                                    );
                                    self.rt.DrawRoundedRectangle(&frr, &border_b, 1.0, None);
                                    draw_text(&self.rt, &self.btn_fmt, "Olvidar", fr, &muted_b);
                                } else if net.secured {
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        "\u{E72E}",
                                        D2D_RECT_F { left: rr.right - 30.0, right: rr.right - 8.0, ..rr },
                                        &muted_b,
                                    );
                                }
                                ry += row_h;
                            }
                            // Thin scrollbar indicator when more networks sit below/above viewport
                            if self.wifi_networks.len() > max_vis {
                                let total = self.wifi_networks.len() as f32;
                                let track_h = (list_bottom - list_top - 4.0).max(20.0);
                                let thumb_h = (track_h * (max_vis as f32 / total)).clamp(18.0, track_h);
                                let max_scroll = self.wifi_networks.len().saturating_sub(max_vis).max(1) as f32;
                                let ratio = start as f32 / max_scroll;
                                let ty = list_top + ratio * (track_h - thumb_h);
                                let sb_rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: w - 8.0,
                                        top: ty,
                                        right: w - 5.0,
                                        bottom: ty + thumb_h,
                                    },
                                    radiusX: 1.5,
                                    radiusY: 1.5,
                                };
                                self.rt.FillRoundedRectangle(&sb_rr, &track_b);
                            }
                        }
                        if self.wifi_pw_target.is_none() {
                            if let Some(ref st_msg) = self.wifi_status {
                                draw_text(
                                    &self.rt,
                                    &self.sub_fmt,
                                    st_msg,
                                    D2D_RECT_F {
                                        left: PAD + 2.0,
                                        top: list_bottom + 2.0,
                                        right: w - PAD - 2.0,
                                        bottom: h - FOOTER_H - 38.0,
                                    },
                                    &muted_b,
                                );
                            }
                        }
                    }
                    QsPage::Bluetooth => {
                        if self.bt_loading && self.bt_devices.is_empty() {
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "Buscando dispositivos Bluetooth…",
                                D2D_RECT_F { left: PAD, top: list_top + 24.0, right: w - PAD, bottom: list_top + 52.0 },
                                &muted_b,
                            );
                        } else if self.bt_devices.is_empty() {
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "No se detectaron dispositivos Bluetooth emparejados.",
                                D2D_RECT_F { left: PAD, top: list_top + 24.0, right: w - PAD, bottom: list_top + 52.0 },
                                &muted_b,
                            );
                        } else {
                            let row_h = 46.0_f32;
                            let max_vis = ((list_bottom - list_top) / row_h).floor().max(1.0) as usize;
                            let start = self.scroll_idx.min(self.bt_devices.len().saturating_sub(max_vis));
                            let mut ry = list_top;
                            for dev in self.bt_devices.iter().skip(start).take(max_vis) {
                                let rr = D2D_RECT_F {
                                    left: PAD,
                                    top: ry,
                                    right: w - PAD,
                                    bottom: ry + row_h - 4.0,
                                };
                                let rrr = D2D1_ROUNDED_RECT { rect: rr, radiusX: 8.0, radiusY: 8.0 };
                                self.rt.FillRoundedRectangle(&rrr, &card_b);
                                self.rt.DrawRoundedRectangle(
                                    &rrr,
                                    if dev.connected { &accent_b } else { &border_b },
                                    1.0,
                                    None,
                                );
                                draw_text(
                                    &self.rt,
                                    &self.icon_fmt,
                                    "\u{E702}",
                                    D2D_RECT_F { left: rr.left + 8.0, right: rr.left + 32.0, ..rr },
                                    if dev.connected { &accent_b } else { &muted_b },
                                );
                                draw_text(
                                    &self.rt,
                                    &self.list_title_fmt,
                                    &dev.name,
                                    D2D_RECT_F { left: rr.left + 36.0, top: rr.top + 3.0, right: rr.right - 12.0, bottom: rr.top + 23.0 },
                                    &fg_b,
                                );
                                draw_text(
                                    &self.rt,
                                    &self.sub_fmt,
                                    if dev.connected { "Conectado" } else { "Emparejado" },
                                    D2D_RECT_F { left: rr.left + 36.0, top: rr.top + 22.0, right: rr.right - 12.0, bottom: rr.bottom - 2.0 },
                                    &muted_b,
                                );
                                ry += row_h;
                            }
                            // Thin scrollbar indicator when more networks sit below/above viewport
                            if self.wifi_networks.len() > max_vis {
                                let total = self.wifi_networks.len() as f32;
                                let track_h = (list_bottom - list_top - 4.0).max(20.0);
                                let thumb_h = (track_h * (max_vis as f32 / total)).clamp(18.0, track_h);
                                let max_scroll = self.wifi_networks.len().saturating_sub(max_vis).max(1) as f32;
                                let ratio = start as f32 / max_scroll;
                                let ty = list_top + ratio * (track_h - thumb_h);
                                let sb_rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: w - 8.0,
                                        top: ty,
                                        right: w - 5.0,
                                        bottom: ty + thumb_h,
                                    },
                                    radiusX: 1.5,
                                    radiusY: 1.5,
                                };
                                self.rt.FillRoundedRectangle(&sb_rr, &track_b);
                            }
                        }
                    }
                    QsPage::Power => {
                        if self.power_loading && self.power_plans.is_empty() {
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "Cargando planes de energía…",
                                D2D_RECT_F { left: PAD, top: list_top + 24.0, right: w - PAD, bottom: list_top + 52.0 },
                                &muted_b,
                            );
                        } else if self.power_plans.is_empty() {
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                "No se encontraron planes de energía.",
                                D2D_RECT_F { left: PAD, top: list_top + 24.0, right: w - PAD, bottom: list_top + 52.0 },
                                &muted_b,
                            );
                        } else {
                            let row_h = 46.0_f32;
                            let max_vis = ((list_bottom - list_top) / row_h).floor().max(1.0) as usize;
                            let start = self.scroll_idx.min(self.power_plans.len().saturating_sub(max_vis));
                            let mut ry = list_top;
                            for (idx, plan) in self.power_plans.iter().enumerate().skip(start).take(max_vis) {
                                let rr = D2D_RECT_F {
                                    left: PAD,
                                    top: ry,
                                    right: w - PAD,
                                    bottom: ry + row_h - 4.0,
                                };
                                let hit = QsHit::PowerItem(idx);
                                self.zones.push((rr, hit));
                                let rrr = D2D1_ROUNDED_RECT { rect: rr, radiusX: 8.0, radiusY: 8.0 };
                                self.rt.FillRoundedRectangle(
                                    &rrr,
                                    if plan.active || self.hovered == Some(hit) { &hover_b } else { &card_b },
                                );
                                self.rt.DrawRoundedRectangle(
                                    &rrr,
                                    if plan.active { &accent_b } else { &border_b },
                                    1.0,
                                    None,
                                );
                                draw_text(
                                    &self.rt,
                                    &self.icon_fmt,
                                    "\u{E83F}",
                                    D2D_RECT_F { left: rr.left + 8.0, right: rr.left + 32.0, ..rr },
                                    if plan.active { &accent_b } else { &muted_b },
                                );
                                draw_text(
                                    &self.rt,
                                    &self.list_title_fmt,
                                    &plan.name,
                                    D2D_RECT_F { left: rr.left + 36.0, top: rr.top + 3.0, right: rr.right - 12.0, bottom: rr.top + 23.0 },
                                    &fg_b,
                                );
                                draw_text(
                                    &self.rt,
                                    &self.sub_fmt,
                                    if plan.active { "Activo" } else { "Clic para activar" },
                                    D2D_RECT_F { left: rr.left + 36.0, top: rr.top + 22.0, right: rr.right - 12.0, bottom: rr.bottom - 2.0 },
                                    &muted_b,
                                );
                                ry += row_h;
                            }
                            // Thin scrollbar indicator when more networks sit below/above viewport
                            if self.wifi_networks.len() > max_vis {
                                let total = self.wifi_networks.len() as f32;
                                let track_h = (list_bottom - list_top - 4.0).max(20.0);
                                let thumb_h = (track_h * (max_vis as f32 / total)).clamp(18.0, track_h);
                                let max_scroll = self.wifi_networks.len().saturating_sub(max_vis).max(1) as f32;
                                let ratio = start as f32 / max_scroll;
                                let ty = list_top + ratio * (track_h - thumb_h);
                                let sb_rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: w - 8.0,
                                        top: ty,
                                        right: w - 5.0,
                                        bottom: ty + thumb_h,
                                    },
                                    radiusX: 1.5,
                                    radiusY: 1.5,
                                };
                                self.rt.FillRoundedRectangle(&sb_rr, &track_b);
                            }
                        }
                    }
                    QsPage::Accessibility => {
                        let row_h = 44.0_f32;
                        let mut ry = list_top;
                        for (idx, (glyph, title, sub, _)) in ACCESS_ITEMS.iter().enumerate() {
                            let rr = D2D_RECT_F {
                                left: PAD,
                                top: ry,
                                right: w - PAD,
                                bottom: ry + row_h - 4.0,
                            };
                            let hit = QsHit::AccessItem(idx);
                            self.zones.push((rr, hit));
                            let rrr = D2D1_ROUNDED_RECT { rect: rr, radiusX: 8.0, radiusY: 8.0 };
                            self.rt.FillRoundedRectangle(
                                &rrr,
                                if self.hovered == Some(hit) { &hover_b } else { &card_b },
                            );
                            self.rt.DrawRoundedRectangle(&rrr, &border_b, 1.0, None);
                            draw_text(
                                &self.rt,
                                &self.icon_fmt,
                                glyph,
                                D2D_RECT_F { left: rr.left + 8.0, right: rr.left + 32.0, ..rr },
                                &fg_b,
                            );
                            draw_text(
                                &self.rt,
                                &self.list_title_fmt,
                                title,
                                D2D_RECT_F { left: rr.left + 36.0, top: rr.top + 2.0, right: rr.right - 12.0, bottom: rr.top + 21.0 },
                                &fg_b,
                            );
                            draw_text(
                                &self.rt,
                                &self.sub_fmt,
                                sub,
                                D2D_RECT_F { left: rr.left + 36.0, top: rr.top + 20.0, right: rr.right - 12.0, bottom: rr.bottom - 2.0 },
                                &muted_b,
                            );
                            ry += row_h;
                        }
                    }
                    QsPage::Audio => {
                        let rr = D2D_RECT_F {
                            left: PAD,
                            top: list_top + 6.0,
                            right: w - PAD,
                            bottom: list_top + 64.0,
                        };
                        self.zones.push((rr, QsHit::AudioToggleMute));
                        let rrr = D2D1_ROUNDED_RECT { rect: rr, radiusX: 8.0, radiusY: 8.0 };
                        self.rt.FillRoundedRectangle(
                            &rrr,
                            if self.hovered == Some(QsHit::AudioToggleMute) { &hover_b } else { &card_b },
                        );
                        self.rt.DrawRoundedRectangle(&rrr, &border_b, 1.0, None);
                        draw_text(
                            &self.rt,
                            &self.icon_fmt,
                            if self.vol.muted { "\u{E74F}" } else { "\u{E767}" },
                            D2D_RECT_F { left: rr.left + 12.0, right: rr.left + 38.0, ..rr },
                            if self.vol.muted { &muted_b } else { &accent_b },
                        );
                        draw_text(
                            &self.rt,
                            &self.list_title_fmt,
                            if self.vol.muted { "Audio silenciado" } else { "Audio activo" },
                            D2D_RECT_F { left: rr.left + 44.0, top: rr.top + 10.0, right: rr.right - 12.0, bottom: rr.top + 32.0 },
                            &fg_b,
                        );
                        let vsub = format!("Volumen maestro: {}% · Clic para alternar silencio", self.vol.percent);
                        draw_text(
                            &self.rt,
                            &self.sub_fmt,
                            &vsub,
                            D2D_RECT_F { left: rr.left + 44.0, top: rr.top + 30.0, right: rr.right - 12.0, bottom: rr.bottom - 8.0 },
                            &muted_b,
                        );
                    }
                    QsPage::Airplane | QsPage::NightLight => {
                        let desc = if self.page == QsPage::Airplane {
                            "Desactiva Wi-Fi, Bluetooth y datos móviles. Windows protege el estado de Modo avión en Configuración."
                        } else {
                            "Reduce la luz azul de la pantalla por la noche para descansar la vista."
                        };
                        draw_text(
                            &self.rt,
                            &self.sub_fmt,
                            desc,
                            D2D_RECT_F {
                                left: PAD + 2.0,
                                top: list_top + 14.0,
                                right: w - PAD - 2.0,
                                bottom: list_top + 78.0,
                            },
                            &muted_b,
                        );
                    }
                    QsPage::Main => {}
                }

                // Subpage bottom action link
                let more_r = D2D_RECT_F {
                    left: PAD,
                    top: h - FOOTER_H - 36.0,
                    right: w - PAD,
                    bottom: h - FOOTER_H - 8.0,
                };
                self.zones.push((more_r, QsHit::SubpageOpenSettings));
                if self.hovered == Some(QsHit::SubpageOpenSettings) {
                    let mrr = D2D1_ROUNDED_RECT { rect: more_r, radiusX: 7.0, radiusY: 7.0 };
                    self.rt.FillRoundedRectangle(&mrr, &hover_b);
                }
                draw_text(
                    &self.rt,
                    &self.sub_fmt,
                    self.page.more_label(),
                    D2D_RECT_F { left: more_r.left + 6.0, right: more_r.right - 6.0, ..more_r },
                    &accent_b,
                );
            } else {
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
                "Reproducir, pausar o cambiar pista"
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
                        self.wifi_ssid.as_deref().unwrap_or("Conectado")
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
                    &fg_b,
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
            draw_text(&self.rt, &self.icon_fmt, "\u{E7F4}", br_open_r, &muted_b);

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
            }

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

            if let Some(fi) = self.focus_idx {
                if let Some((fr, _)) = self.zones.get(fi) {
                    let focus_r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: (fr.left - 1.5).max(1.5),
                            top: (fr.top - 1.5).max(1.5),
                            right: (fr.right + 1.5).min(w - 1.5),
                            bottom: (fr.bottom + 1.5).min(h - 1.5),
                        },
                        radiusX: 8.0,
                        radiusY: 8.0,
                    };
                    self.rt.DrawRoundedRectangle(&focus_r, &accent_b, 2.0, None);
                }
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

static ACTIVE_QS_HWND: AtomicIsize = AtomicIsize::new(0);
static QS_MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);
const WM_XBUTTONDOWN: u32 = 0x020B;

/// Global low-level mouse hook active ONLY while Quick Settings is visible.
/// Ensures any click outside the Control Center dismisses it immediately even when
/// Windows ActiveWindowTracking or focus rules prevent a fresh `WA_INACTIVE`.
unsafe extern "system" fn qs_mouse_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if matches!(
            msg,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        ) {
            let raw = ACTIVE_QS_HWND.load(Ordering::Relaxed);
            if raw != 0 && lparam.0 != 0 {
                let qs_hwnd = HWND(raw as *mut std::ffi::c_void);
                let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let mut rc = RECT::default();
                if GetWindowRect(qs_hwnd, &mut rc).is_ok() {
                    let pt = ms.pt;
                    if pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom {
                        let _ = PostMessageW(qs_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe fn install_qs_mouse_hook(hwnd: HWND) {
    ACTIVE_QS_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    if QS_MOUSE_HOOK.load(Ordering::Relaxed) == 0 {
        if let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(qs_mouse_hook_proc), None, 0) {
            QS_MOUSE_HOOK.store(hook.0 as isize, Ordering::SeqCst);
        }
    }
}

unsafe fn uninstall_qs_mouse_hook() {
    ACTIVE_QS_HWND.store(0, Ordering::SeqCst);
    let raw = QS_MOUSE_HOOK.swap(0, Ordering::SeqCst);
    if raw != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(raw as *mut std::ffi::c_void));
    }
}

unsafe fn hide_qs_window(hwnd: HWND, record_deactivate: bool) {
    uninstall_qs_mouse_hook();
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
                st.focus_idx = None;
                st.tracking_mouse = false;
                qs_backend::zeroize_string(&mut st.wifi_pw_text);
                st.wifi_pw_target = None;
                st.wifi_pw_show = false;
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
                // If Windows "Activate a window by hovering over it" (ActiveWindowTracking) is ON,
                // moving the mouse off Quick Settings fires WA_INACTIVE with no click and no
                // task-switch shortcut. Ignore that hover-only deactivation so it stays open until
                // the user clicks outside (handled by WH_MOUSE_LL) or presses Esc/Alt+Tab/Win.
                let mut tracking_on: i32 = 0;
                let hover_tracking = SystemParametersInfoW(
                    SPI_GETACTIVEWINDOWTRACKING,
                    0,
                    Some(&mut tracking_on as *mut i32 as *mut std::ffi::c_void),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok()
                    && tracking_on != 0;
                if hover_tracking {
                    let btn_down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_MBUTTON.0 as i32) as u16 & 0x8000) != 0;
                    let switcher_down = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0
                        || (GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0;
                    if !btn_down && !switcher_down {
                        return LRESULT(0);
                    }
                }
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
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let consumed = QS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.wifi_pw_target.take().is_some() {
                                qs_backend::zeroize_string(&mut st.wifi_pw_text);
                                st.wifi_status = None;
                                st.request_paint();
                                return true;
                            }
                            if st.page != QsPage::Main {
                                st.page = QsPage::Main;
                                st.scroll_idx = 0;
                                st.hovered = None;
                                st.focus_idx = None;
                                st.request_paint();
                                return true;
                            }
                        }
                    }
                    false
                });
                if !consumed {
                    hide();
                }
                return LRESULT(0);
            } else if vk == VK_BACK.0 {
                QS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.wifi_pw_target.is_some() && !st.wifi_pw_text.is_empty() {
                                st.wifi_pw_text.pop();
                                st.request_paint();
                            }
                        }
                    }
                });
                return LRESULT(0);
            } else if vk == VK_RETURN.0 {
                let submit = QS_STATE.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|b| b.as_ref().and_then(|st| st.wifi_pw_target.clone().map(|s| (s, st.wifi_pw_text.clone()))))
                });
                if let Some((ssid, pw)) = submit {
                    submit_wifi_password_checked(hwnd, ssid, pw);
                    return LRESULT(0);
                }
            }

            // Keyboard navigation (Tab / Shift+Tab / Arrows / Space / Enter) when not typing a password
            let mut kb_action: Option<(QsAction, Option<(HWND, u32)>)> = None;
            let mut kb_vol: Option<u8> = None;
            let mut kb_bright: Option<u8> = None;
            let shift_down = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let handled = QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.wifi_pw_target.is_some() {
                            return false;
                        }
                        let len = st.zones.len();
                        if len == 0 {
                            return false;
                        }
                        if vk == VK_TAB.0 {
                            let next = match st.focus_idx {
                                None => if shift_down { len - 1 } else { 0 },
                                Some(i) if shift_down => if i == 0 { len - 1 } else { i - 1 },
                                Some(i) => (i + 1) % len,
                            };
                            st.focus_idx = Some(next);
                            st.request_paint();
                            return true;
                        } else if vk == VK_DOWN.0 {
                            let next = match st.focus_idx {
                                None => 0,
                                Some(i) => (i + 1) % len,
                            };
                            st.focus_idx = Some(next);
                            st.request_paint();
                            return true;
                        } else if vk == VK_UP.0 {
                            let next = match st.focus_idx {
                                None => len - 1,
                                Some(0) => len - 1,
                                Some(i) => i - 1,
                            };
                            st.focus_idx = Some(next);
                            st.request_paint();
                            return true;
                        } else if vk == VK_LEFT.0 || vk == VK_RIGHT.0 {
                            let delta: i16 = if vk == VK_RIGHT.0 { 5 } else { -5 };
                            let focused_hit = st.focus_idx.and_then(|i| st.zones.get(i).map(|z| z.1));
                            match focused_hit {
                                Some(QsHit::MuteBtn | QsHit::SoundSettings | QsHit::AudioToggleMute)
                                    if st.vol.available =>
                                {
                                    let p = (st.vol.percent as i16 + delta).clamp(0, 100) as u8;
                                    st.vol.percent = p;
                                    if p > 0 {
                                        st.vol.muted = false;
                                    }
                                    kb_vol = Some(p);
                                    st.request_paint();
                                    return true;
                                }
                                Some(QsHit::DisplayRow) if st.brightness_supported => {
                                    let p = (st.brightness as i16 + delta).clamp(0, 100) as u8;
                                    st.brightness = p;
                                    kb_bright = Some(p);
                                    st.request_paint();
                                    return true;
                                }
                                _ => {
                                    let next = match st.focus_idx {
                                        None => 0,
                                        Some(i) if vk == VK_RIGHT.0 => (i + 1) % len,
                                        Some(0) => len - 1,
                                        Some(i) => i - 1,
                                    };
                                    st.focus_idx = Some(next);
                                    st.request_paint();
                                    return true;
                                }
                            }
                        } else if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                            if let Some(fi) = st.focus_idx {
                                if let Some((_, hit)) = st.zones.get(fi).copied() {
                                    kb_action = Some(st.hit_to_action(hit));
                                    return true;
                                }
                            }
                        }
                    }
                }
                false
            });
            if let Some(p) = kb_vol {
                system_info::set_volume_percent(p);
            }
            if let Some(b) = kb_bright {
                system_info::set_brightness_percent(b);
            }
            if let Some((act, owner_info)) = kb_action {
                dispatch_qs_action(hwnd, act, owner_info);
            }
            if handled {
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            let ch_u16 = (wparam.0 & 0xFFFF) as u16;
            if ch_u16 >= 0x20 && ch_u16 != 0x7F {
                if let Some(ch) = char::from_u32(ch_u16 as u32) {
                    let consumed = QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                if st.wifi_pw_target.is_some() && st.wifi_pw_text.chars().count() < 64 {
                                    st.wifi_pw_text.push(ch);
                                    st.request_paint();
                                    return true;
                                }
                            }
                        }
                        false
                    });
                    if consumed {
                        return LRESULT(0);
                    }
                }
            }
        }
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam.0);
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.page != QsPage::Main && st.wifi_pw_target.is_none() {
                            let len = match st.page {
                                QsPage::Wifi => st.wifi_networks.len(),
                                QsPage::Bluetooth => st.bt_devices.len(),
                                QsPage::Power => st.power_plans.len(),
                                _ => 0,
                            };
                            let max_vis = ((QS_H - FOOTER_H - 94.0) / 46.0).floor().max(1.0) as usize;
                            let max_scroll = len.saturating_sub(max_vis);
                            if delta < 0 && st.scroll_idx < max_scroll {
                                st.scroll_idx += 1;
                                st.request_paint();
                            } else if delta > 0 && st.scroll_idx > 0 {
                                st.scroll_idx = st.scroll_idx.min(max_scroll).saturating_sub(1);
                                st.request_paint();
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_WIFI_READY => {
            let is_prelim = wparam.0 == 1;
            if let Ok(mut g) = PENDING_WIFI.lock() {
                if let Some(nets) = g.take() {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                if !is_prelim {
                                    st.wifi_loading = false;
                                }
                                let order_changed = st.wifi_networks.len() != nets.len()
                                    || st
                                        .wifi_networks
                                        .iter()
                                        .zip(nets.iter())
                                        .any(|(a, b)| a.ssid != b.ssid || a.connected != b.connected || a.saved != b.saved);
                                if order_changed {
                                    st.pressed = None;
                                    st.hovered = None;
                                }
                                let max_vis = ((QS_H - FOOTER_H - 94.0) / 46.0).floor().max(1.0) as usize;
                                st.scroll_idx = st.scroll_idx.min(nets.len().saturating_sub(max_vis));
                                st.wifi_ssid = nets.iter().find(|n| n.connected).map(|n| n.ssid.clone());
                                st.wifi_networks = nets;
                                st.request_paint();
                            }
                        }
                    });
                }
            }
            return LRESULT(0);
        }
        WM_WIFI_CONNECT_DONE => {
            if let Ok(mut g) = PENDING_WIFI_STATUS.lock() {
                if let Some((msg, ok, failed_ssid)) = g.take() {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.wifi_status = Some(msg);
                                if ok {
                                    st.wifi_pw_target = None;
                                    qs_backend::zeroize_string(&mut st.wifi_pw_text);
                                } else if let Some(ssid) = failed_ssid {
                                    // Prompt for password on failed saved/new connect so user can fix a stale key.
                                    st.wifi_pw_target = Some(ssid);
                                    st.wifi_pw_show = false;
                                }
                                st.request_paint();
                            }
                        }
                    });
                    if ok {
                        spawn_wifi_scan(hwnd);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_BT_READY => {
            if let Ok(mut g) = PENDING_BT.lock() {
                if let Some(devs) = g.take() {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.bt_loading = false;
                                st.bt_devices = devs;
                                st.request_paint();
                            }
                        }
                    });
                }
            }
            return LRESULT(0);
        }
        WM_POWER_READY => {
            if let Ok(mut g) = PENDING_POWER.lock() {
                if let Some(plans) = g.take() {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.power_loading = false;
                                st.power_plans = plans;
                                st.request_paint();
                            }
                        }
                    });
                }
            }
            return LRESULT(0);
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
                            st.focus_idx = None;
                            st.pressed = st.hit_test(dx, dy);
                        } else {
                            st.focus_idx = None;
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
                                let (act, oi) = st.hit_to_action(hit);
                                action = act;
                                owner_info = oi;
                            }
                        }
                    }
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            dispatch_qs_action(hwnd, action, owner_info);
            return LRESULT(0);
        }
        WM_CLOSE => {
            hide_qs_window(hwnd, true);
            return LRESULT(0);
        }
        WM_DESTROY => {
            uninstall_qs_mouse_hook();
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn dispatch_qs_action(
    hwnd: HWND,
    action: QsAction,
    owner_info: Option<(HWND, u32)>,
) {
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
                QsAction::OpenPage(page) => {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.page = page;
                                st.scroll_idx = 0;
                                st.hovered = None;
                                st.wifi_pw_target = None;
                                qs_backend::zeroize_string(&mut st.wifi_pw_text);
                                st.wifi_status = None;
                                match page {
                                    QsPage::Wifi => st.wifi_loading = true,
                                    QsPage::Bluetooth => st.bt_loading = true,
                                    QsPage::Power => st.power_loading = true,
                                    _ => {}
                                }
                                st.request_paint();
                            }
                        }
                    });
                    match page {
                        QsPage::Wifi => spawn_wifi_scan(hwnd),
                        QsPage::Bluetooth => spawn_bt_scan(hwnd),
                        QsPage::Power => spawn_power_scan(hwnd),
                        _ => {}
                    }
                }
                QsAction::RefreshPage => {
                    let page = QS_STATE.with(|cell| {
                        let Ok(mut b) = cell.try_borrow_mut() else {
                            return QsPage::Main;
                        };
                        let Some(st) = b.as_mut() else {
                            return QsPage::Main;
                        };
                        match st.page {
                            QsPage::Wifi => st.wifi_loading = true,
                            QsPage::Bluetooth => st.bt_loading = true,
                            QsPage::Power => st.power_loading = true,
                            _ => {}
                        }
                        st.request_paint();
                        st.page
                    });
                    match page {
                        QsPage::Wifi => spawn_wifi_scan(hwnd),
                        QsPage::Bluetooth => spawn_bt_scan(hwnd),
                        QsPage::Power => spawn_power_scan(hwnd),
                        _ => {}
                    }
                }
                QsAction::ClickWifi(idx) => {
                    let target = QS_STATE.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|b| b.as_ref().and_then(|st| st.wifi_networks.get(idx).cloned()))
                    });
                    if let Some(net) = target {
                        if net.connected {
                            // Connected network uses the explicit Desconectar button
                        } else if net.saved || !net.secured {
                            start_wifi_connect(hwnd, net.ssid, None, !net.saved && !net.secured);
                        } else {
                            QS_STATE.with(|cell| {
                                if let Ok(mut b) = cell.try_borrow_mut() {
                                    if let Some(st) = b.as_mut() {
                                        st.wifi_pw_target = Some(net.ssid);
                                        st.wifi_pw_text.clear();
                                        st.wifi_pw_show = false;
                                        st.wifi_status = None;
                                        st.request_paint();
                                    }
                                }
                            });
                        }
                    }
                }
                QsAction::DisconnectWifi => {
                    let raw = hwnd.0 as isize;
                    std::thread::spawn(move || {
                        let res = qs_backend::disconnect_wifi();
                        if let Ok(mut g) = PENDING_WIFI_STATUS.lock() {
                            *g = Some(match res {
                                Ok(()) => ("Desconectado".to_string(), true, None),
                                Err(e) => (e, false, None),
                            });
                        }
                        unsafe {
                            let _ = PostMessageW(
                                HWND(raw as *mut std::ffi::c_void),
                                WM_WIFI_CONNECT_DONE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    });
                }
                QsAction::ForgetWifi(idx) => {
                    let target = QS_STATE.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|b| b.as_ref().and_then(|st| st.wifi_networks.get(idx).map(|n| n.ssid.clone())))
                    });
                    if let Some(ssid) = target {
                        let raw = hwnd.0 as isize;
                        std::thread::spawn(move || {
                            let res = qs_backend::forget_wifi(&ssid);
                            if let Ok(mut g) = PENDING_WIFI_STATUS.lock() {
                                *g = Some(match res {
                                    Ok(()) => (format!("Perfil {ssid} olvidado"), true, None),
                                    Err(e) => (e, false, None),
                                });
                            }
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(raw as *mut std::ffi::c_void),
                                    WM_WIFI_CONNECT_DONE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        });
                    }
                }
                QsAction::TogglePwShow => {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.wifi_pw_show = !st.wifi_pw_show;
                                st.request_paint();
                            }
                        }
                    });
                }
                QsAction::SubmitWifiPassword => {
                    let submit = QS_STATE.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|b| b.as_ref().and_then(|st| st.wifi_pw_target.clone().map(|s| (s, st.wifi_pw_text.clone()))))
                    });
                    if let Some((ssid, pw)) = submit {
                        submit_wifi_password_checked(hwnd, ssid, pw);
                    }
                }
                QsAction::CancelWifiPassword => {
                    QS_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.wifi_pw_target = None;
                                qs_backend::zeroize_string(&mut st.wifi_pw_text);
                                st.wifi_status = None;
                                st.request_paint();
                            }
                        }
                    });
                }
                QsAction::SelectPowerPlan(idx) => {
                    let guid = QS_STATE.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|b| b.as_ref().and_then(|st| st.power_plans.get(idx).map(|p| p.guid.clone())))
                    });
                    if let Some(g) = guid {
                        let raw = hwnd.0 as isize;
                        std::thread::spawn(move || {
                            let _ = qs_backend::set_power_plan(&g);
                            let plans = qs_backend::list_power_plans();
                            if let Ok(mut lock) = PENDING_POWER.lock() {
                                *lock = Some(plans);
                            }
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(raw as *mut std::ffi::c_void),
                                    WM_POWER_READY,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        });
                    }
                }
                QsAction::RunAccessItem(idx) => {
                    if let Some((_, _, _, target)) = ACCESS_ITEMS.get(idx) {
                        hide();
                        if target.ends_with(".exe") {
                            let exe = system_info::system32_exe(target);
                            let _ = std::process::Command::new(exe).spawn();
                        } else {
                            system_info::open_uri(target);
                        }
                    }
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
            Some(list_title_fmt),
            Some(btn_fmt),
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
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                12.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                11.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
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
                focus_idx: None,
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
                list_title_fmt,
                btn_fmt,
                icon_fmt,
                icon_lg_fmt,
                zones: Vec::new(),
                vol_track: None,
                bright_track: None,
                page: QsPage::Main,
                scroll_idx: 0,
                wifi_loading: false,
                wifi_ssid: None,
                wifi_networks: Vec::new(),
                wifi_pw_target: None,
                wifi_pw_text: String::new(),
                wifi_pw_show: false,
                wifi_status: None,
                bt_loading: false,
                bt_devices: Vec::new(),
                power_loading: false,
                power_plans: Vec::new(),
            });
        });
    }
}

fn spawn_wifi_scan(hwnd: HWND) {
    if WIFI_SCAN_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                WIFI_SCAN_IN_FLIGHT.store(false, Ordering::Release);
            }
        }
        let _guard = ResetGuard;

        // Stage 1: instant parallel cache read so the list appears in ~100ms.
        let cached = qs_backend::scan_wifi_networks_cached();
        if let Ok(mut g) = PENDING_WIFI.lock() {
            *g = Some(cached);
        }
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut std::ffi::c_void),
                WM_WIFI_READY,
                WPARAM(1),
                LPARAM(0),
            );
        }

        // Stage 2: active hardware radio scan to discover nearby networks not yet cached.
        if qs_backend::trigger_wlan_scan() {
            std::thread::sleep(Duration::from_millis(1400));
            let fresh = qs_backend::scan_wifi_networks_cached();
            if let Ok(mut g) = PENDING_WIFI.lock() {
                *g = Some(fresh);
            }
        }
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut std::ffi::c_void),
                WM_WIFI_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

fn submit_wifi_password_checked(hwnd: HWND, ssid: String, mut pw: String) {
    if pw.chars().count() < 8 {
        qs_backend::zeroize_string(&mut pw);
        QS_STATE.with(|cell| {
            if let Ok(mut b) = cell.try_borrow_mut() {
                if let Some(st) = b.as_mut() {
                    st.wifi_status = Some("La clave debe tener al menos 8 caracteres".to_string());
                    st.request_paint();
                }
            }
        });
        return;
    }
    start_wifi_connect(hwnd, ssid, Some(pw), false);
}

fn start_wifi_connect(hwnd: HWND, ssid: String, mut password: Option<String>, create_open: bool) {
    QS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.wifi_status = Some(format!("Conectando a {ssid}…"));
                st.request_paint();
            }
        }
    });
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let ssid_fail = ssid.clone();
        let res = qs_backend::connect_wifi(&ssid, password.as_deref(), create_open);
        if let Some(ref mut pw) = password {
            qs_backend::zeroize_string(pw);
        }
        if let Ok(mut g) = PENDING_WIFI_STATUS.lock() {
            *g = Some(match res {
                Ok(msg) => (msg, true, None),
                Err(e) => (e, false, Some(ssid_fail)),
            });
        }
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut std::ffi::c_void),
                WM_WIFI_CONNECT_DONE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

fn spawn_bt_scan(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let devs = qs_backend::scan_bt_devices();
        if let Ok(mut g) = PENDING_BT.lock() {
            *g = Some(devs);
        }
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut std::ffi::c_void),
                WM_BT_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

fn spawn_power_scan(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let plans = qs_backend::list_power_plans();
        if let Ok(mut g) = PENDING_POWER.lock() {
            *g = Some(plans);
        }
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut std::ffi::c_void),
                WM_POWER_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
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
                    let anim_on = crate::system_info::animations_enabled();
                    let slide_px = if anim_on {
                        (12.0 * sc).round() as i32
                    } else {
                        0
                    };

                    st.target_x = x;
                    st.target_y = y;
                    st.slide_px = slide_px;
                    st.page = QsPage::Main;
                    st.scroll_idx = 0;
                    st.focus_idx = None;
                    st.wifi_ssid = if sys.network == NetworkState::Connected {
                        qs_backend::connected_wifi_ssid()
                    } else {
                        None
                    };
                    st.wifi_pw_target = None;
                    st.wifi_pw_text.clear();
                    st.wifi_status = None;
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
    if let Some((h, x, start_y, px_w, px_h, slide_px)) = show_cmd {
        unsafe {
            let _ = SetWindowPos(h, HWND_TOPMOST, x, start_y, px_w, px_h, SWP_SHOWWINDOW);
            taskbar_native::activate_popup(h);
            install_qs_mouse_hook(h);
            QS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.opening = false;
                    }
                }
            });
            let _ = InvalidateRect(h, None, false);
            if slide_px > 0 {
                SetTimer(h, TIMER_QS_ANIM, 16, None);
            }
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
