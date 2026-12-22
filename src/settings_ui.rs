use std::cell::RefCell;
use std::mem::size_of;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, ASFW_ANY, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HTCLIENT, HWND_NOTOPMOST, HWND_TOP,
    HWND_TOPMOST, IDC_ARROW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_HIDE, SW_RESTORE, SW_SHOW, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE,
    WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_POPUP,
};

use crate::backdrop;
use crate::config::{
    is_startup_enabled, set_startup_enabled, AccentPreset, BackdropMaterial, BarMode, BlurLevel,
    Config, PalettePosition,
};
use crate::system_info::open_uri;
use crate::taskbar_native;
use crate::theme::{accent_color, palette, rgba};

const WIN_W: f32 = 760.0;
const WIN_H: f32 = 640.0;
const TITLE_H: f32 = 42.0;
const SIDEBAR_W: f32 = 186.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_SETTINGS_ANIM: usize = 31;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Appearance,
    Modules,
    About,
}

impl Tab {
    fn all() -> [Tab; 4] {
        [Tab::General, Tab::Appearance, Tab::Modules, Tab::About]
    }
    fn glyph(self) -> &'static str {
        match self {
            Tab::General => "\u{E713}",
            Tab::Appearance => "\u{E790}",
            Tab::Modules => "\u{E8A9}", // ViewAll
            Tab::About => "\u{E946}",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Appearance => "Apariencia",
            Tab::Modules => "Módulos",
            Tab::About => "Acerca de",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DropdownId {
    PalettePosition,
    Material,
    Blur,
    Height,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    CloseWin,
    SelectTab(Tab),
    ToggleStartup,
    ToggleReplaceTaskbar,
    ToggleClock24h,
    ToggleDesktopPeek,
    OpenConfigFile,
    ResetDefaults,
    RestoreExplorer,
    QuitApp,
    ToggleDropdown(DropdownId),
    SetMaterial(BackdropMaterial),
    SetBlur(BlurLevel),
    SetAccent(AccentPreset),
    SetPalettePosition(PalettePosition),
    SetMode(BarMode),
    ToggleCompactWidth,
    ToggleAutoHide,
    SetHeight(i32),
    ToggleMod(&'static str),
}

struct OpenDropdownMenu {
    rect: D2D_RECT_F,
    items: Vec<(&'static str, Action, bool)>,
    enabled: bool,
}

struct HitZone {
    rect: D2D_RECT_F,
    action: Action,
}

struct SettingsState {
    hwnd: HWND,
    owner_hwnd: HWND,
    notify_msg: u32,
    dpi: f32,
    cfg: Config,
    dark: bool,
    startup: bool,
    tab: Tab,
    scroll_y: f32,
    target_scroll_y: f32,
    scroll_anim_running: bool,
    last_anim_tick: Instant,
    max_scroll: f32,
    hovered: Option<Action>,
    pressed: Option<Action>,
    focus_idx: Option<usize>,
    tracking_mouse: bool,
    opacity_slider_rect: Option<D2D_RECT_F>,
    dragging_opacity: bool,
    settings_slider_rect: Option<D2D_RECT_F>,
    dragging_settings_opacity: bool,
    confirm_reset: bool,
    confirm_quit: bool,
    open_dropdown: Option<DropdownId>,
    open_dropdown_rect: Option<D2D_RECT_F>,
    zones: Vec<HitZone>,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    px_w: u32,
    px_h: u32,
    h1_fmt: IDWriteTextFormat,
    section_fmt: IDWriteTextFormat,
    row_title_fmt: IDWriteTextFormat,
    row_sub_fmt: IDWriteTextFormat,
    pill_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
}

enum DeferredSettingsOp {
    Hide(HWND),
    OpenUri(String),
    RestoreExplorer,
    Quit(HWND),
}

thread_local! {
    static SETTINGS_STATE: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

impl SettingsState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn request_paint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn sync_external_lists_from_disk(&mut self) {
        // Preserve pinned apps and tray customizations written externally (TinyStart / Tray)
        // while Settings was open so saving from Settings never wipes them out.
        let disk = Config::load();
        self.cfg.pinned = disk.pinned;
        self.cfg.tray_order = disk.tray_order;
        self.cfg.pinned_tray = disk.pinned_tray;
    }

    fn notify_owner(&mut self) {
        self.sync_external_lists_from_disk();
        self.notify_owner_raw();
    }

    fn notify_owner_raw(&self) {
        let _ = self.cfg.save();
        unsafe {
            if !self.owner_hwnd.is_invalid() {
                let _ = PostMessageW(self.owner_hwnd, self.notify_msg, WPARAM(0), LPARAM(0));
            }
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

    fn post_live_opacity(&self, op: u8) {
        unsafe {
            if !self.owner_hwnd.is_invalid() {
                let _ = PostMessageW(
                    self.owner_hwnd,
                    self.notify_msg,
                    WPARAM(1),
                    LPARAM(op as isize),
                );
            }
        }
    }

    fn start_scroll_anim(&mut self) {
        if !self.scroll_anim_running {
            self.scroll_anim_running = true;
            self.last_anim_tick = Instant::now();
            unsafe {
                SetTimer(self.hwnd, TIMER_SETTINGS_ANIM, 16, None);
            }
        }
    }

    fn stop_scroll_anim(&mut self) {
        if self.scroll_anim_running {
            self.scroll_anim_running = false;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_SETTINGS_ANIM);
            }
        }
    }

    /// Applies a settings action. Returns an optional deferred Win32 operation
    /// so `ShowWindow` / `ShellExecuteW` never run while `SETTINGS_STATE` is borrowed (Invariant 1).
    fn apply_action(&mut self, action: Action) -> Option<DeferredSettingsOp> {
        if !matches!(action, Action::QuitApp) {
            self.confirm_quit = false;
        }
        if !matches!(action, Action::ToggleDropdown(_)) {
            self.open_dropdown = None;
        }
        match action {
            Action::ToggleDropdown(id) => {
                if id == DropdownId::Blur && self.cfg.material != BackdropMaterial::Glass {
                    return None;
                }
                self.open_dropdown = if self.open_dropdown == Some(id) {
                    None
                } else {
                    Some(id)
                };
                self.request_paint();
                return None;
            }
            Action::CloseWin => {
                self.stop_scroll_anim();
                unsafe {
                    let _ = self.rt.Resize(&D2D_SIZE_U {
                        width: 1,
                        height: 1,
                    });
                }
                return Some(DeferredSettingsOp::Hide(self.hwnd));
            }
            Action::SelectTab(t) => {
                self.tab = t;
                self.scroll_y = 0.0;
                self.target_scroll_y = 0.0;
                self.stop_scroll_anim();
                self.confirm_reset = false;
                self.request_paint();
                return None;
            }
            Action::ToggleStartup => {
                self.startup = !self.startup;
                set_startup_enabled(self.startup);
                self.request_paint();
                return None;
            }
            Action::ToggleReplaceTaskbar => {
                self.cfg.replace_native_taskbar = !self.cfg.replace_native_taskbar;
            }
            Action::ToggleClock24h => {
                self.cfg.clock_24h = !self.cfg.clock_24h;
            }
            Action::ToggleDesktopPeek => {
                self.cfg.desktop_peek = !self.cfg.desktop_peek;
            }
            Action::OpenConfigFile => {
                self.sync_external_lists_from_disk();
                let _ = self.cfg.save();
                let path = Config::config_path();
                if let Some(s) = path.to_str() {
                    return Some(DeferredSettingsOp::OpenUri(s.to_string()));
                }
                return None;
            }
            Action::ResetDefaults => {
                if !self.confirm_reset {
                    self.confirm_reset = true;
                    self.request_paint();
                    return None;
                }
                self.confirm_reset = false;
                self.cfg = Config::default();
                backdrop::apply_frosted_window_backdrop(self.hwnd, self.dark);
                self.notify_owner_raw();
                self.request_paint();
                return None;
            }
            Action::RestoreExplorer => {
                self.cfg.replace_native_taskbar = false;
                let _ = self.cfg.save();
                self.notify_owner_raw();
                self.request_paint();
                return Some(DeferredSettingsOp::RestoreExplorer);
            }
            Action::QuitApp => {
                if !self.confirm_quit {
                    self.confirm_quit = true;
                    self.request_paint();
                    return None;
                }
                self.confirm_quit = false;
                self.sync_external_lists_from_disk();
                let _ = self.cfg.save();
                return Some(DeferredSettingsOp::Quit(self.owner_hwnd));
            }
            Action::SetMaterial(m) => {
                self.cfg.material = m;
            }
            Action::SetBlur(b) => {
                if self.cfg.material != BackdropMaterial::Glass {
                    return None;
                }
                self.cfg.blur_level = b;
            }
            Action::SetAccent(a) => {
                self.cfg.accent = a;
            }
            Action::SetPalettePosition(pos) => {
                self.cfg.palette_position = pos;
            }
            Action::SetMode(m) => {
                self.cfg.mode = m;
            }
            Action::ToggleCompactWidth => {
                self.cfg.compact_width = !self.cfg.compact_width;
            }
            Action::ToggleAutoHide => {
                self.cfg.auto_hide = !self.cfg.auto_hide;
            }
            Action::SetHeight(h) => {
                self.cfg.height = h;
            }
            Action::ToggleMod(name) => match name {
                "start" => self.cfg.modules.start = !self.cfg.modules.start,
                "apps" => self.cfg.modules.apps = !self.cfg.modules.apps,
                "system_tray" => self.cfg.modules.system_tray = !self.cfg.modules.system_tray,
                "volume" => self.cfg.modules.volume = !self.cfg.modules.volume,
                "network" => self.cfg.modules.network = !self.cfg.modules.network,
                "battery" => self.cfg.modules.battery = !self.cfg.modules.battery,
                "clock" => self.cfg.modules.clock = !self.cfg.modules.clock,
                "show_desktop" => self.cfg.modules.show_desktop = !self.cfg.modules.show_desktop,
                "pal_pinned" => self.cfg.palette_sections.pinned = !self.cfg.palette_sections.pinned,
                "pal_recent" => self.cfg.palette_sections.recent = !self.cfg.palette_sections.recent,
                "pal_apps" => self.cfg.palette_sections.apps = !self.cfg.palette_sections.apps,
                "pal_ai" => self.cfg.palette_sections.ai = !self.cfg.palette_sections.ai,
                "pal_commands" => {
                    self.cfg.palette_sections.commands = !self.cfg.palette_sections.commands
                }
                "pal_more_apps" => {
                    self.cfg.palette_sections.more_apps = !self.cfg.palette_sections.more_apps
                }
                _ => {}
            },
        }
        self.notify_owner();
        self.request_paint();
        None
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<Action> {
        let outside_content_clip = dip_x > SIDEBAR_W && (dip_y < TITLE_H + 46.0 || dip_y > WIN_H - 10.0);
        let in_popup = self.open_dropdown_rect.is_some_and(|dr| {
            dip_x >= dr.left && dip_x <= dr.right && dip_y >= dr.top && dip_y <= dr.bottom
        });
        for z in self.zones.iter().rev() {
            let zone_in_popup = self.open_dropdown_rect.is_some_and(|dr| {
                z.rect.left >= dr.left - 1.0
                    && z.rect.right <= dr.right + 1.0
                    && z.rect.top >= dr.top - 1.0
                    && z.rect.bottom <= dr.bottom + 1.0
            });
            // Never bleed clicks/hover through an open dropdown popup to controls behind it.
            if in_popup && !zone_in_popup {
                return None;
            }
            if outside_content_clip
                && !zone_in_popup
                && z.rect.left >= SIDEBAR_W
                && z.action != Action::CloseWin
            {
                continue;
            }
            if dip_x >= z.rect.left
                && dip_x <= z.rect.right
                && dip_y >= z.rect.top
                && dip_y <= z.rect.bottom
            {
                return Some(z.action);
            }
        }
        None
    }

    fn paint(&mut self) {
        self.zones.clear();
        self.opacity_slider_rect = None;
        self.settings_slider_rect = None;
        self.open_dropdown_rect = None;
        let mut pending_dropdown: Option<OpenDropdownMenu> = None;
        let dark = self.dark;
        let w = WIN_W;
        let h = WIN_H;

        let pal = palette(self.cfg.accent, dark, self.cfg.settings_opacity);
        unsafe {
            self.rt.BeginDraw();
            // Native Windows 11 frosted Acrylic (DWMSBT_TRANSIENTWINDOW) + smooth D2D frost tint.
            // Mapping settings_opacity (20..=100) to a readable alpha floor prevents raw bleed-through
            // of terminal/browser text behind Settings labels.
            self.rt.Clear(Some(&crate::theme::rgba(0.0, 0.0, 0.0, 0.0)));
            let op_t = settings_opacity_fraction(self.cfg.settings_opacity);
            let tint_col = if dark {
                let a = 0.20 + op_t * 0.78; // 0.20 (genuine translucent glass at 20%) .. 0.98 (solid)
                rgba(0.08, 0.085, 0.10, a)
            } else {
                let a = 0.22 + op_t * 0.76; // 0.22 (translucent light) .. 0.98 (solid)
                rgba(0.96, 0.965, 0.98, a)
            };
            if let Ok(bg_b) = self.rt.CreateSolidColorBrush(&tint_col, None) {
                self.rt.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: w,
                        bottom: h,
                    },
                    &bg_b,
                );
            }
            // Subtle layered sidebar rail (Arke / Fluent 2 depth)
            let rail_col = if dark {
                rgba(0.0, 0.0, 0.0, 0.18)
            } else {
                rgba(0.0, 0.0, 0.0, 0.03)
            };
            if let Ok(rail_b) = self.rt.CreateSolidColorBrush(&rail_col, None) {
                self.rt.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: SIDEBAR_W,
                        bottom: h,
                    },
                    &rail_b,
                );
            }

            let fg = pal.fg;
            let muted = pal.muted;
            let card_bg = pal.card_bg;
            let hover_bg = pal.hover_bg;
            let border_col = pal.border;
            let green = pal.accent;
            let switch_off = pal.switch_off;
            let white = pal.accent_fg;
            let danger_hover = pal.danger_hover;

            let Ok(fg_b) = self.rt.CreateSolidColorBrush(&fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(muted_b) = self.rt.CreateSolidColorBrush(&muted, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(card_b) = self.rt.CreateSolidColorBrush(&card_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(hover_b) = self.rt.CreateSolidColorBrush(&hover_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(border_b) = self.rt.CreateSolidColorBrush(&border_col, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(green_b) = self.rt.CreateSolidColorBrush(&green, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(sw_off_b) = self.rt.CreateSolidColorBrush(&switch_off, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(white_b) = self.rt.CreateSolidColorBrush(&white, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(danger_b) = self.rt.CreateSolidColorBrush(&danger_hover, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            // Crisp 1px specular glass rim
            let outer_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: 8.0,
                radiusY: 8.0,
            };
            self.rt.DrawRoundedRectangle(&outer_rr, &border_b, 1.0, None);

            // Titlebar
            draw_text(
                &self.rt,
                &self.icon_fmt,
                "\u{E713}",
                D2D_RECT_F {
                    left: 14.0,
                    top: 0.0,
                    right: 34.0,
                    bottom: TITLE_H,
                },
                &muted_b,
            );
            draw_text(
                &self.rt,
                &self.row_title_fmt,
                "Configuración",
                D2D_RECT_F {
                    left: 38.0,
                    top: 0.0,
                    right: 220.0,
                    bottom: TITLE_H,
                },
                &fg_b,
            );

            // Close button (top-right)
            let close_r = D2D_RECT_F {
                left: w - 42.0,
                top: 6.0,
                right: w - 10.0,
                bottom: TITLE_H - 6.0,
            };
            self.zones.push(HitZone {
                rect: close_r,
                action: Action::CloseWin,
            });
            if self.hovered == Some(Action::CloseWin) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: close_r,
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                self.rt.FillRoundedRectangle(&rr, &danger_b);
            }
            draw_text(&self.rt, &self.icon_fmt, "\u{E8BB}", close_r, &fg_b);

            // Sidebar vertical divider
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: SIDEBAR_W,
                    y: TITLE_H,
                },
                D2D_POINT_2F { x: SIDEBAR_W, y: h },
                &border_b,
                1.0,
                None,
            );

            // Sidebar nav items
            for (i, tab) in Tab::all().iter().enumerate() {
                let y = TITLE_H + 10.0 + i as f32 * 38.0;
                let r = D2D_RECT_F {
                    left: 12.0,
                    top: y,
                    right: SIDEBAR_W - 12.0,
                    bottom: y + 32.0,
                };
                let act = Action::SelectTab(*tab);
                self.zones.push(HitZone {
                    rect: r,
                    action: act,
                });
                let is_sel = self.tab == *tab;
                let is_hov = self.hovered == Some(act);
                if is_sel || is_hov {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, if is_sel { &hover_b } else { &card_b });
                    if is_sel {
                        let bar = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: r.left + 2.0,
                                top: r.top + 7.0,
                                right: r.left + 5.0,
                                bottom: r.bottom - 7.0,
                            },
                            radiusX: 1.5,
                            radiusY: 1.5,
                        };
                        self.rt.FillRoundedRectangle(&bar, &green_b);
                    }
                }
                draw_text(
                    &self.rt,
                    &self.icon_fmt,
                    tab.glyph(),
                    D2D_RECT_F {
                        left: r.left + 12.0,
                        top: r.top,
                        right: r.left + 32.0,
                        bottom: r.bottom,
                    },
                    if is_sel { &fg_b } else { &muted_b },
                );
                draw_text(
                    &self.rt,
                    &self.row_title_fmt,
                    tab.label(),
                    D2D_RECT_F {
                        left: r.left + 38.0,
                        top: r.top,
                        right: r.right - 8.0,
                        bottom: r.bottom,
                    },
                    if is_sel { &fg_b } else { &muted_b },
                );
            }

            // Content area
            let cx = SIDEBAR_W + 28.0;
            let cw = w - cx - 28.0;

            // Page heading
            draw_text(
                &self.rt,
                &self.h1_fmt,
                self.tab.label(),
                D2D_RECT_F {
                    left: cx,
                    top: TITLE_H + 8.0,
                    right: cx + cw,
                    bottom: TITLE_H + 40.0,
                },
                &fg_b,
            );

            let content_top = TITLE_H + 54.0;
            let clip_top = TITLE_H + 46.0;
            let clip_bottom = h - 10.0;
            self.rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: SIDEBAR_W + 1.0,
                    top: clip_top,
                    right: w - 4.0,
                    bottom: clip_bottom,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            let mut y = content_top - self.scroll_y;

            match self.tab {
                Tab::General => {
                    // Section: Inicio y sistema
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Inicio y sistema",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;

                    let card_rows = [
                        (
                            "\u{E768}", // Play (startup)
                            "Iniciar al iniciar sesión en Windows",
                            "Abre TinyBar automáticamente al encender el equipo",
                            self.startup,
                            Action::ToggleStartup,
                        ),
                        (
                            "\u{E7F4}",
                            "Reemplazar barra de tareas de Windows",
                            "Oculta la barra nativa mientras TinyBar está activo",
                            self.cfg.replace_native_taskbar,
                            Action::ToggleReplaceTaskbar,
                        ),
                        (
                            "\u{E917}", // Clock
                            "Reloj en formato 24 horas",
                            "Muestra 15:30 en lugar de 3:30 PM",
                            self.cfg.clock_24h,
                            Action::ToggleClock24h,
                        ),
                        (
                            "\u{E890}", // View (eye)
                            "Vistazo al escritorio (Aero Peek)",
                            "Previsualiza el escritorio al pasar el cursor por Mostrar escritorio",
                            self.cfg.desktop_peek,
                            Action::ToggleDesktopPeek,
                        ),
                    ];
                    let row_h = 54.0_f32;
                    let card_h = row_h * card_rows.len() as f32;
                    draw_card(&self.rt, cx, y, cw, card_h, &card_b, &border_b);

                    for (idx, (glyph, title, sub, val, act)) in card_rows.iter().enumerate() {
                        let ry = y + idx as f32 * row_h;
                        if idx > 0 {
                            self.rt.DrawLine(
                                D2D_POINT_2F { x: cx + 14.0, y: ry },
                                D2D_POINT_2F {
                                    x: cx + cw - 14.0,
                                    y: ry,
                                },
                                &border_b,
                                1.0,
                                None,
                            );
                        }
                        let row_r = D2D_RECT_F {
                            left: cx,
                            top: ry,
                            right: cx + cw,
                            bottom: ry + row_h,
                        };
                        self.zones.push(HitZone {
                            rect: row_r,
                            action: *act,
                        });
                        if self.hovered == Some(*act) {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: cx + 2.0,
                                    top: ry + 2.0,
                                    right: cx + cw - 2.0,
                                    bottom: ry + row_h - 2.0,
                                },
                                radiusX: 8.0,
                                radiusY: 8.0,
                            };
                            self.rt.FillRoundedRectangle(&rr, &hover_b);
                        }
                        draw_text(
                            &self.rt,
                            &self.icon_fmt,
                            glyph,
                            D2D_RECT_F {
                                left: cx + 14.0,
                                top: ry,
                                right: cx + 38.0,
                                bottom: ry + row_h,
                            },
                            &muted_b,
                        );
                        draw_text(
                            &self.rt,
                            &self.row_title_fmt,
                            title,
                            D2D_RECT_F {
                                left: cx + 46.0,
                                top: ry + 8.0,
                                right: cx + cw - 66.0,
                                bottom: ry + 28.0,
                            },
                            &fg_b,
                        );
                        draw_text(
                            &self.rt,
                            &self.row_sub_fmt,
                            sub,
                            D2D_RECT_F {
                                left: cx + 46.0,
                                top: ry + 28.0,
                                right: cx + cw - 66.0,
                                bottom: ry + 46.0,
                            },
                            &muted_b,
                        );
                        draw_switch(
                            &self.rt,
                            cx + cw - 52.0,
                            ry + (row_h - 20.0) * 0.5,
                            *val,
                            &green_b,
                            &sw_off_b,
                            &white_b,
                            &fg_b,
                        );
                    }

                    y += card_h + 22.0;

                    // Section: Datos de configuración
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Datos de configuración",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;

                    let reset_lbl = if self.confirm_reset {
                        "¿Confirmar?"
                    } else {
                        "Restablecer"
                    };
                    let reset_sub = if self.confirm_reset {
                        "Haz clic de nuevo para restaurar los valores por defecto"
                    } else {
                        "Vuelve a Acrylic, modo flotante y módulos por defecto"
                    };
                    let quit_lbl = if self.confirm_quit {
                        "¿Confirmar?"
                    } else {
                        "Salir"
                    };
                    let quit_sub = if self.confirm_quit {
                        "Haz clic de nuevo para salir y restaurar la barra de Windows"
                    } else {
                        "Cierra TinyBar y vuelve a mostrar la barra nativa de Windows"
                    };
                    let btn_rows = [
                        (
                            "\u{E8E5}",
                            "Archivo de configuración (config.toml)",
                            "Abre o respalda tu configuración manualmente",
                            "Abrir…",
                            Action::OpenConfigFile,
                            false,
                        ),
                        (
                            "\u{E72C}", // Refresh (reset defaults)
                            "Restablecer valores predeterminados",
                            reset_sub,
                            reset_lbl,
                            Action::ResetDefaults,
                            false,
                        ),
                        (
                            "\u{E838}", // FolderOpen / Explorer
                            "Restaurar barra nativa de Windows",
                            "Muestra la barra nativa de Explorer y desactiva el reemplazo",
                            "Restaurar",
                            Action::RestoreExplorer,
                            false,
                        ),
                        (
                            "\u{E7E8}", // Power / Exit
                            "Salir (restaurar barra de Windows)",
                            quit_sub,
                            quit_lbl,
                            Action::QuitApp,
                            true,
                        ),
                    ];
                    let bh = 54.0 * btn_rows.len() as f32;
                    draw_card(&self.rt, cx, y, cw, bh, &card_b, &border_b);
                    for (idx, (glyph, title, sub, btn_lbl, act, danger)) in
                        btn_rows.iter().enumerate()
                    {
                        let ry = y + idx as f32 * 54.0;
                        if idx > 0 {
                            self.rt.DrawLine(
                                D2D_POINT_2F { x: cx + 14.0, y: ry },
                                D2D_POINT_2F {
                                    x: cx + cw - 14.0,
                                    y: ry,
                                },
                                &border_b,
                                1.0,
                                None,
                            );
                        }
                        draw_text(
                            &self.rt,
                            &self.icon_fmt,
                            glyph,
                            D2D_RECT_F {
                                left: cx + 14.0,
                                top: ry,
                                right: cx + 38.0,
                                bottom: ry + 54.0,
                            },
                            &muted_b,
                        );
                        draw_text(
                            &self.rt,
                            &self.row_title_fmt,
                            title,
                            D2D_RECT_F {
                                left: cx + 46.0,
                                top: ry + 8.0,
                                right: cx + cw - 110.0,
                                bottom: ry + 28.0,
                            },
                            &fg_b,
                        );
                        draw_text(
                            &self.rt,
                            &self.row_sub_fmt,
                            sub,
                            D2D_RECT_F {
                                left: cx + 46.0,
                                top: ry + 28.0,
                                right: cx + cw - 110.0,
                                bottom: ry + 46.0,
                            },
                            &muted_b,
                        );
                        let br = D2D_RECT_F {
                            left: cx + cw - 104.0,
                            top: ry + 13.0,
                            right: cx + cw - 14.0,
                            bottom: ry + 41.0,
                        };
                        self.zones.push(HitZone {
                            rect: br,
                            action: *act,
                        });
                        let rr = D2D1_ROUNDED_RECT {
                            rect: br,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        };
                        self.rt.FillRoundedRectangle(
                            &rr,
                            if self.hovered == Some(*act) {
                                if *danger {
                                    &danger_b
                                } else {
                                    &hover_b
                                }
                            } else {
                                &card_b
                            },
                        );
                        self.rt.DrawRoundedRectangle(&rr, &border_b, 1.0, None);
                        draw_text(&self.rt, &self.pill_fmt, btn_lbl, br, &fg_b);
                    }
                    y += bh + 22.0;

                    // Command palette default position (independent overlay)
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Posición de la paleta de comandos",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;
                    let pos_items: Vec<(&'static str, Action, bool)> = PalettePosition::all()
                        .iter()
                        .map(|pos| {
                            (
                                pos.label(),
                                Action::SetPalettePosition(*pos),
                                self.cfg.palette_position == *pos,
                            )
                        })
                        .collect();
                    let pos_h = draw_dropdown_field(
                        &self.rt,
                        cx,
                        y,
                        cw,
                        DropdownId::PalettePosition,
                        self.cfg.palette_position.label(),
                        &pos_items,
                        self.open_dropdown,
                        self.hovered,
                        true,
                        &mut self.zones,
                        &mut pending_dropdown,
                        &self.row_title_fmt,
                        &self.icon_fmt,
                        &card_b,
                        &hover_b,
                        &border_b,
                        &green_b,
                        &fg_b,
                        &muted_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "También puedes arrastrar la paleta desde la barra superior o inferior y quedará donde la sueltes",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y + pos_h + 6.0,
                            right: cx + cw,
                            bottom: y + pos_h + 22.0,
                        },
                        &muted_b,
                    );
                    y += pos_h + 30.0;
                }
                Tab::Appearance => {
                    // Material selector card
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Material DWM nativo",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;
                    let mats = [
                        BackdropMaterial::Glass,
                        BackdropMaterial::Acrylic,
                        BackdropMaterial::Mica,
                        BackdropMaterial::MicaAlt,
                        BackdropMaterial::Solid,
                    ];
                    let mat_items: Vec<(&'static str, Action, bool)> = mats
                        .iter()
                        .map(|mat| (mat.label(), Action::SetMaterial(*mat), self.cfg.material == *mat))
                        .collect();
                    let mat_h = draw_dropdown_field(
                        &self.rt,
                        cx,
                        y,
                        cw,
                        DropdownId::Material,
                        self.cfg.material.label(),
                        &mat_items,
                        self.open_dropdown,
                        self.hovered,
                        true,
                        &mut self.zones,
                        &mut pending_dropdown,
                        &self.row_title_fmt,
                        &self.icon_fmt,
                        &card_b,
                        &hover_b,
                        &border_b,
                        &green_b,
                        &fg_b,
                        &muted_b,
                    );
                    y += mat_h + 16.0;

                    // Continuous Glass Transparency / Opacity slider for the taskbar (0% -> 100%)
                    let op_title = format!(
                        "Transparencia de la barra ({}% opacidad)",
                        self.cfg.glass_opacity
                    );
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        &op_title,
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 22.0;
                    draw_card(&self.rt, cx, y, cw, 54.0, &card_b, &border_b);

                    let label_w = 34.0_f32;
                    let track_left = cx + 14.0 + label_w + 8.0;
                    let track_right = cx + cw - 14.0 - label_w - 8.0;
                    let track_cy = y + 27.0;
                    let track_h = 5.0_f32;

                    self.opacity_slider_rect = Some(D2D_RECT_F {
                        left: track_left,
                        top: y + 8.0,
                        right: track_right,
                        bottom: y + 46.0,
                    });

                    // Left "0%" and right "100%" labels
                    draw_text(
                        &self.rt,
                        &self.pill_fmt,
                        "0%",
                        D2D_RECT_F {
                            left: cx + 10.0,
                            top: y + 12.0,
                            right: cx + 10.0 + label_w,
                            bottom: y + 42.0,
                        },
                        &muted_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.pill_fmt,
                        "100%",
                        D2D_RECT_F {
                            left: track_right + 8.0,
                            top: y + 12.0,
                            right: cx + cw - 10.0,
                            bottom: y + 42.0,
                        },
                        &muted_b,
                    );

                    // Unfilled track
                    let track_bg_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: track_left,
                            top: track_cy - track_h * 0.5,
                            right: track_right,
                            bottom: track_cy + track_h * 0.5,
                        },
                        radiusX: 2.5,
                        radiusY: 2.5,
                    };
                    self.rt.FillRoundedRectangle(&track_bg_rr, &sw_off_b);

                    // Filled progress + draggable thumb
                    let frac = (self.cfg.glass_opacity.min(100) as f32) / 100.0;
                    let thumb_x = track_left + frac * (track_right - track_left);
                    if thumb_x > track_left + 1.0 {
                        let fill_rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: track_left,
                                top: track_cy - track_h * 0.5,
                                right: thumb_x,
                                bottom: track_cy + track_h * 0.5,
                            },
                            radiusX: 2.5,
                            radiusY: 2.5,
                        };
                        self.rt.FillRoundedRectangle(&fill_rr, &green_b);
                    }

                    let thumb_r = if self.dragging_opacity { 8.5_f32 } else { 7.5_f32 };
                    let thumb_outer = D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: thumb_x,
                            y: track_cy,
                        },
                        radiusX: thumb_r,
                        radiusY: thumb_r,
                    };
                    self.rt.FillEllipse(&thumb_outer, &green_b);
                    let thumb_inner = D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: thumb_x,
                            y: track_cy,
                        },
                        radiusX: thumb_r - 2.5,
                        radiusY: thumb_r - 2.5,
                    };
                    self.rt.FillEllipse(&thumb_inner, &white_b);
                    y += 68.0;

                    // Independent Settings window opacity slider (0% -> 100%)
                    let set_op_title = format!(
                        "Transparencia de Configuración ({}% opacidad)",
                        self.cfg.settings_opacity
                    );
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        &set_op_title,
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 22.0;
                    draw_card(&self.rt, cx, y, cw, 54.0, &card_b, &border_b);

                    let s_label_w = 56.0_f32;
                    let s_track_left = cx + 14.0 + s_label_w + 8.0;
                    let s_track_cy = y + 27.0;
                    self.settings_slider_rect = Some(D2D_RECT_F {
                        left: s_track_left,
                        top: y + 8.0,
                        right: track_right,
                        bottom: y + 46.0,
                    });
                    draw_text(
                        &self.rt,
                        &self.pill_fmt,
                        "Mín 20%",
                        D2D_RECT_F {
                            left: cx + 10.0,
                            top: y + 12.0,
                            right: cx + 10.0 + s_label_w,
                            bottom: y + 42.0,
                        },
                        &muted_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.pill_fmt,
                        "100%",
                        D2D_RECT_F {
                            left: track_right + 8.0,
                            top: y + 12.0,
                            right: cx + cw - 10.0,
                            bottom: y + 42.0,
                        },
                        &muted_b,
                    );
                    let s_track_bg = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: s_track_left,
                            top: s_track_cy - track_h * 0.5,
                            right: track_right,
                            bottom: s_track_cy + track_h * 0.5,
                        },
                        radiusX: 2.5,
                        radiusY: 2.5,
                    };
                    self.rt.FillRoundedRectangle(&s_track_bg, &sw_off_b);
                    let s_frac = settings_opacity_fraction(self.cfg.settings_opacity);
                    let s_thumb_x = s_track_left + s_frac * (track_right - s_track_left);
                    if s_thumb_x > s_track_left + 1.0 {
                        let s_fill = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: s_track_left,
                                top: s_track_cy - track_h * 0.5,
                                right: s_thumb_x,
                                bottom: s_track_cy + track_h * 0.5,
                            },
                            radiusX: 2.5,
                            radiusY: 2.5,
                        };
                        self.rt.FillRoundedRectangle(&s_fill, &green_b);
                    }
                    let s_thumb_r = if self.dragging_settings_opacity {
                        8.5_f32
                    } else {
                        7.5_f32
                    };
                    let s_outer = D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: s_thumb_x,
                            y: s_track_cy,
                        },
                        radiusX: s_thumb_r,
                        radiusY: s_thumb_r,
                    };
                    self.rt.FillEllipse(&s_outer, &green_b);
                    let s_inner = D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: s_thumb_x,
                            y: s_track_cy,
                        },
                        radiusX: s_thumb_r - 2.5,
                        radiusY: s_thumb_r - 2.5,
                    };
                    self.rt.FillEllipse(&s_inner, &white_b);
                    y += 68.0;

                    // Blur level selector (Sin blur / Suave / Fuerte)
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Desenfoque (Blur)",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 22.0;
                    let is_glass = self.cfg.material == BackdropMaterial::Glass;
                    let blurs = [BlurLevel::None, BlurLevel::Soft, BlurLevel::Strong];
                    let blur_items: Vec<(&'static str, Action, bool)> = blurs
                        .iter()
                        .map(|bl| (bl.label(), Action::SetBlur(*bl), is_glass && self.cfg.blur_level == *bl))
                        .collect();
                    let blur_label = if is_glass {
                        self.cfg.blur_level.label()
                    } else {
                        "Solo disponible en Glass"
                    };
                    let blur_h = draw_dropdown_field(
                        &self.rt,
                        cx,
                        y,
                        cw,
                        DropdownId::Blur,
                        blur_label,
                        &blur_items,
                        self.open_dropdown,
                        self.hovered,
                        is_glass,
                        &mut self.zones,
                        &mut pending_dropdown,
                        &self.row_title_fmt,
                        &self.icon_fmt,
                        &card_b,
                        &hover_b,
                        &border_b,
                        &green_b,
                        &fg_b,
                        &muted_b,
                    );
                    y += blur_h + 16.0;

                    // Accent color selector (Arke-style: compact row of pure color circles, ring on selected)
                    let preview_accent = match self.hovered {
                        Some(Action::SetAccent(p)) => p,
                        _ => self.cfg.accent,
                    };
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        &format!("Color de acento · {}", preview_accent.label()),
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 22.0;
                    draw_card(&self.rt, cx, y, cw, 54.0, &card_b, &border_b);
                    let presets = AccentPreset::all();
                    let n = presets.len() as f32;
                    let cell_w = (cw - 28.0) / n;
                    let cy = y + 27.0;
                    for (i, preset) in presets.iter().enumerate() {
                        let ccx = cx + 14.0 + (i as f32 + 0.5) * cell_w;
                        let act = Action::SetAccent(*preset);
                        self.zones.push(HitZone {
                            rect: D2D_RECT_F {
                                left: ccx - 16.0,
                                top: cy - 16.0,
                                right: ccx + 16.0,
                                bottom: cy + 16.0,
                            },
                            action: act,
                        });
                        let active = self.cfg.accent == *preset;
                        let is_hover = self.hovered == Some(act);
                        let dot_col = accent_color(*preset, dark);
                        let dot_r = if active || is_hover { 10.5 } else { 10.0 };
                        if let Ok(dot_b) = self.rt.CreateSolidColorBrush(&dot_col, None) {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: ccx, y: cy },
                                    radiusX: dot_r,
                                    radiusY: dot_r,
                                },
                                &dot_b,
                            );
                        }
                        if active {
                            self.rt.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: ccx, y: cy },
                                    radiusX: 14.0,
                                    radiusY: 14.0,
                                },
                                &fg_b,
                                1.75,
                                None,
                            );
                        } else if is_hover {
                            self.rt.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: ccx, y: cy },
                                    radiusX: 13.5,
                                    radiusY: 13.5,
                                },
                                &muted_b,
                                1.25,
                                None,
                            );
                        }
                    }
                    y += 68.0;


                    // Mode & Compact width
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Forma y posición",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;
                    draw_card(&self.rt, cx, y, cw, 168.0, &card_b, &border_b);

                    // Row 1: Floating vs Edge
                    let mode_w = (cw - 28.0 - 10.0) / 2.0;
                    for (i, (mode, label)) in [
                        (BarMode::Floating, "Flotante (bordes redondeados)"),
                        (BarMode::Edge, "Pegada al borde"),
                    ]
                    .iter()
                    .enumerate()
                    {
                        let px = cx + 14.0 + i as f32 * (mode_w + 10.0);
                        let pr = D2D_RECT_F {
                            left: px,
                            top: y + 12.0,
                            right: px + mode_w,
                            bottom: y + 46.0,
                        };
                        let act = Action::SetMode(*mode);
                        self.zones.push(HitZone {
                            rect: pr,
                            action: act,
                        });
                        let active = self.cfg.mode == *mode;
                        let rr = D2D1_ROUNDED_RECT {
                            rect: pr,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        self.rt.FillRoundedRectangle(
                            &rr,
                            if active || self.hovered == Some(act) {
                                &hover_b
                            } else {
                                &card_b
                            },
                        );
                        self.rt.DrawRoundedRectangle(
                            &rr,
                            if active { &green_b } else { &border_b },
                            if active { 1.5 } else { 1.0 },
                            None,
                        );
                        draw_text(&self.rt, &self.pill_fmt, label, pr, &fg_b);
                    }

                    // Divider + compact width toggle
                    let ry2 = y + 58.0;
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: cx + 14.0, y: ry2 },
                        D2D_POINT_2F {
                            x: cx + cw - 14.0,
                            y: ry2,
                        },
                        &border_b,
                        1.0,
                        None,
                    );
                    self.zones.push(HitZone {
                        rect: D2D_RECT_F {
                            left: cx,
                            top: ry2,
                            right: cx + cw,
                            bottom: y + 114.0,
                        },
                        action: Action::ToggleCompactWidth,
                    });
                    if self.hovered == Some(Action::ToggleCompactWidth) {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: cx + 2.0,
                                top: ry2 + 2.0,
                                right: cx + cw - 2.0,
                                bottom: y + 112.0,
                            },
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        self.rt.FillRoundedRectangle(&rr, &hover_b);
                    }
                    draw_text(
                        &self.rt,
                        &self.row_title_fmt,
                        "Ancho corto (ajustado al contenido)",
                        D2D_RECT_F {
                            left: cx + 16.0,
                            top: ry2 + 8.0,
                            right: cx + cw - 70.0,
                            bottom: ry2 + 28.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "Acorta la barra al contenido tanto en modo flotante como pegada al borde",
                        D2D_RECT_F {
                            left: cx + 16.0,
                            top: ry2 + 28.0,
                            right: cx + cw - 70.0,
                            bottom: ry2 + 46.0,
                        },
                        &muted_b,
                    );
                    draw_switch(
                        &self.rt,
                        cx + cw - 52.0,
                        ry2 + 18.0,
                        self.cfg.compact_width,
                        &green_b,
                        &sw_off_b,
                        &white_b,
                        &fg_b,
                    );

                    // Divider + auto-hide toggle
                    let ry3 = y + 114.0;
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: cx + 14.0, y: ry3 },
                        D2D_POINT_2F {
                            x: cx + cw - 14.0,
                            y: ry3,
                        },
                        &border_b,
                        1.0,
                        None,
                    );
                    self.zones.push(HitZone {
                        rect: D2D_RECT_F {
                            left: cx,
                            top: ry3,
                            right: cx + cw,
                            bottom: y + 168.0,
                        },
                        action: Action::ToggleAutoHide,
                    });
                    if self.hovered == Some(Action::ToggleAutoHide) {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: cx + 2.0,
                                top: ry3 + 2.0,
                                right: cx + cw - 2.0,
                                bottom: y + 166.0,
                            },
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        self.rt.FillRoundedRectangle(&rr, &hover_b);
                    }
                    draw_text(
                        &self.rt,
                        &self.row_title_fmt,
                        "Ocultar automáticamente",
                        D2D_RECT_F {
                            left: cx + 16.0,
                            top: ry3 + 8.0,
                            right: cx + cw - 70.0,
                            bottom: ry3 + 28.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "Las ventanas usan pantalla completa detrás y la barra aparece al tocar el borde",
                        D2D_RECT_F {
                            left: cx + 16.0,
                            top: ry3 + 28.0,
                            right: cx + cw - 70.0,
                            bottom: ry3 + 46.0,
                        },
                        &muted_b,
                    );
                    draw_switch(
                        &self.rt,
                        cx + cw - 52.0,
                        ry3 + 18.0,
                        self.cfg.auto_hide,
                        &green_b,
                        &sw_off_b,
                        &white_b,
                        &fg_b,
                    );
                    y += 184.0;

                    // Height selector
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Altura de la barra",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;
                    let heights = [
                        (36, "Compacta (36 px)"),
                        (40, "Equilibrada (40 px)"),
                        (44, "Cómoda (44 px)"),
                    ];
                    let height_items: Vec<(&'static str, Action, bool)> = heights
                        .iter()
                        .map(|(hv, label)| (*label, Action::SetHeight(*hv), self.cfg.height == *hv))
                        .collect();
                    let height_label = heights
                        .iter()
                        .find(|(hv, _)| *hv == self.cfg.height)
                        .map(|(_, l)| *l)
                        .unwrap_or("Personalizada");
                    let height_h = draw_dropdown_field(
                        &self.rt,
                        cx,
                        y,
                        cw,
                        DropdownId::Height,
                        height_label,
                        &height_items,
                        self.open_dropdown,
                        self.hovered,
                        true,
                        &mut self.zones,
                        &mut pending_dropdown,
                        &self.row_title_fmt,
                        &self.icon_fmt,
                        &card_b,
                        &hover_b,
                        &border_b,
                        &green_b,
                        &fg_b,
                        &muted_b,
                    );
                    y += height_h + 12.0;
                }
                Tab::Modules => {
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Módulos de la barra",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;
                    let mods = [
                        ("\u{E721}", "start", "Botón Inicio (TinyStart)", self.cfg.modules.start),
                        ("\u{E71D}", "apps", "Apps abiertas y fijadas", self.cfg.modules.apps),
                        (
                            "\u{E70E}",
                            "system_tray",
                            "Bandeja del sistema (auto-oculta si está vacía)",
                            self.cfg.modules.system_tray,
                        ),
                        ("\u{E767}", "volume", "Control de Volumen", self.cfg.modules.volume),
                        ("\u{E701}", "network", "Estado de Red", self.cfg.modules.network),
                        (
                            "\u{E83F}",
                            "battery",
                            "Batería (solo en laptops)",
                            self.cfg.modules.battery,
                        ),
                        ("\u{E823}", "clock", "Reloj", self.cfg.modules.clock),
                        (
                            "\u{E7F4}",
                            "show_desktop",
                            "Mostrar escritorio (borde derecho)",
                            self.cfg.modules.show_desktop,
                        ),
                    ];
                    let row_h = 48.0_f32;
                    let card_h = row_h * mods.len() as f32;
                    draw_card(&self.rt, cx, y, cw, card_h, &card_b, &border_b);
                    for (idx, (glyph, key, label, val)) in mods.iter().enumerate() {
                        let ry = y + idx as f32 * row_h;
                        if idx > 0 {
                            self.rt.DrawLine(
                                D2D_POINT_2F { x: cx + 14.0, y: ry },
                                D2D_POINT_2F {
                                    x: cx + cw - 14.0,
                                    y: ry,
                                },
                                &border_b,
                                1.0,
                                None,
                            );
                        }
                        let act = Action::ToggleMod(key);
                        self.zones.push(HitZone {
                            rect: D2D_RECT_F {
                                left: cx,
                                top: ry,
                                right: cx + cw,
                                bottom: ry + row_h,
                            },
                            action: act,
                        });
                        if self.hovered == Some(act) {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: cx + 2.0,
                                    top: ry + 2.0,
                                    right: cx + cw - 2.0,
                                    bottom: ry + row_h - 2.0,
                                },
                                radiusX: 8.0,
                                radiusY: 8.0,
                            };
                            self.rt.FillRoundedRectangle(&rr, &hover_b);
                        }
                        draw_text(
                            &self.rt,
                            &self.icon_fmt,
                            glyph,
                            D2D_RECT_F {
                                left: cx + 14.0,
                                top: ry,
                                right: cx + 40.0,
                                bottom: ry + row_h,
                            },
                            &muted_b,
                        );
                        draw_text(
                            &self.rt,
                            &self.row_title_fmt,
                            label,
                            D2D_RECT_F {
                                left: cx + 44.0,
                                top: ry,
                                right: cx + cw - 66.0,
                                bottom: ry + row_h,
                            },
                            &fg_b,
                        );
                        draw_switch(
                            &self.rt,
                            cx + cw - 52.0,
                            ry + (row_h - 20.0) * 0.5,
                            *val,
                            &green_b,
                            &sw_off_b,
                            &white_b,
                            &fg_b,
                        );
                    }
                    y += card_h + 22.0;

                    // Command Palette (TinyStart) home sections
                    draw_text(
                        &self.rt,
                        &self.section_fmt,
                        "Paleta de comandos (TinyStart)",
                        D2D_RECT_F {
                            left: cx + 2.0,
                            top: y,
                            right: cx + cw,
                            bottom: y + 20.0,
                        },
                        &muted_b,
                    );
                    y += 26.0;
                    let pal_mods = [
                        ("\u{E718}", "pal_pinned", "Fijadas", self.cfg.palette_sections.pinned),
                        ("\u{E81C}", "pal_recent", "Recientes", self.cfg.palette_sections.recent),
                        ("\u{E71D}", "pal_apps", "Aplicaciones", self.cfg.palette_sections.apps),
                        ("\u{E99A}", "pal_ai", "Inteligencia artificial (IA)", self.cfg.palette_sections.ai),
                        ("\u{E756}", "pal_commands", "Comandos del sistema", self.cfg.palette_sections.commands),
                        ("\u{E8A9}", "pal_more_apps", "Más aplicaciones", self.cfg.palette_sections.more_apps),
                    ];
                    let pal_card_h = row_h * pal_mods.len() as f32;
                    draw_card(&self.rt, cx, y, cw, pal_card_h, &card_b, &border_b);
                    for (idx, (glyph, key, label, val)) in pal_mods.iter().enumerate() {
                        let ry = y + idx as f32 * row_h;
                        if idx > 0 {
                            self.rt.DrawLine(
                                D2D_POINT_2F { x: cx + 14.0, y: ry },
                                D2D_POINT_2F {
                                    x: cx + cw - 14.0,
                                    y: ry,
                                },
                                &border_b,
                                1.0,
                                None,
                            );
                        }
                        let act = Action::ToggleMod(key);
                        self.zones.push(HitZone {
                            rect: D2D_RECT_F {
                                left: cx,
                                top: ry,
                                right: cx + cw,
                                bottom: ry + row_h,
                            },
                            action: act,
                        });
                        if self.hovered == Some(act) {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: cx + 2.0,
                                    top: ry + 2.0,
                                    right: cx + cw - 2.0,
                                    bottom: ry + row_h - 2.0,
                                },
                                radiusX: 8.0,
                                radiusY: 8.0,
                            };
                            self.rt.FillRoundedRectangle(&rr, &hover_b);
                        }
                        draw_text(
                            &self.rt,
                            &self.icon_fmt,
                            glyph,
                            D2D_RECT_F {
                                left: cx + 14.0,
                                top: ry,
                                right: cx + 40.0,
                                bottom: ry + row_h,
                            },
                            &muted_b,
                        );
                        draw_text(
                            &self.rt,
                            &self.row_title_fmt,
                            label,
                            D2D_RECT_F {
                                left: cx + 44.0,
                                top: ry,
                                right: cx + cw - 66.0,
                                bottom: ry + row_h,
                            },
                            &fg_b,
                        );
                        draw_switch(
                            &self.rt,
                            cx + cw - 52.0,
                            ry + (row_h - 20.0) * 0.5,
                            *val,
                            &green_b,
                            &sw_off_b,
                            &white_b,
                            &fg_b,
                        );
                    }
                    y += pal_card_h + 12.0;
                }
                Tab::About => {
                    draw_card(&self.rt, cx, y, cw, 224.0, &card_b, &border_b);
                    draw_text(
                        &self.rt,
                        &self.h1_fmt,
                        concat!("TinyBar v", env!("CARGO_PKG_VERSION")),
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 18.0,
                            right: cx + cw - 20.0,
                            bottom: y + 48.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "Barra de tareas ultra liviana para Windows 11 · Rust + Win32 + Direct2D + Taffy",
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 52.0,
                            right: cx + cw - 20.0,
                            bottom: y + 72.0,
                        },
                        &muted_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "• Win / Win+Space / Alt+Space: abre TinyStart sin la barra",
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 86.0,
                            right: cx + cw - 20.0,
                            bottom: y + 106.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "• Tab / clic derecho: acciones · Ctrl+clic / Alt+Enter: abrir como admin",
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 110.0,
                            right: cx + cw - 20.0,
                            bottom: y + 130.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "• Arrastra TinyStart desde la búsqueda o redimensiónalo desde los bordes",
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 134.0,
                            right: cx + cw - 20.0,
                            bottom: y + 154.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "• Rueda sobre Volumen: sube y baja el sonido al instante",
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 158.0,
                            right: cx + cw - 20.0,
                            bottom: y + 178.0,
                        },
                        &fg_b,
                    );
                    draw_text(
                        &self.rt,
                        &self.row_sub_fmt,
                        "• Recuperación de emergencia: tinybar.exe --restore",
                        D2D_RECT_F {
                            left: cx + 20.0,
                            top: y + 188.0,
                            right: cx + cw - 20.0,
                            bottom: y + 208.0,
                        },
                        &muted_b,
                    );
                    y += 224.0;
                }
            }
            self.rt.PopAxisAlignedClip();

            let content_h = (y + self.scroll_y) - content_top + 12.0;
            let view_h = clip_bottom - content_top;
            self.max_scroll = (content_h - view_h).max(0.0);
            if self.scroll_y > self.max_scroll {
                self.scroll_y = self.max_scroll;
            }
            if self.target_scroll_y > self.max_scroll {
                self.target_scroll_y = self.max_scroll;
            }
            if self.max_scroll > 1.0 {
                let track_h = clip_bottom - clip_top - 8.0;
                let thumb_h = (track_h * (view_h / content_h)).clamp(28.0, track_h);
                let ratio = self.scroll_y / self.max_scroll;
                let ty = clip_top + 4.0 + ratio * (track_h - thumb_h);
                let sb_col = scrollbar_thumb_color(self.dark, self.scroll_anim_running);
                if let Ok(sb_b) = self.rt.CreateSolidColorBrush(&sb_col, None) {
                    let sb_rr = scrollbar_thumb_rect(w, ty, thumb_h);
                    self.rt.FillRoundedRectangle(&sb_rr, &sb_b);
                }
            }

            if let Some(menu) = pending_dropdown {
                if menu.rect.bottom > clip_top && menu.rect.top < clip_bottom {
                let menu_col = if self.dark {
                    rgba(0.145, 0.15, 0.168, 1.0)
                } else {
                    rgba(0.985, 0.985, 0.992, 1.0)
                };
                if let Ok(menu_b) = self.rt.CreateSolidColorBrush(&menu_col, None) {
                    let row_h = 36.0_f32;
                    let pad = 4.0_f32;
                    let total_h = menu.items.len() as f32 * row_h + pad * 2.0;
                    let mut top = menu.rect.bottom + 4.0;
                    if top + total_h > clip_bottom - 2.0 {
                        top = (menu.rect.top - 4.0 - total_h).max(clip_top + 4.0);
                    }
                    let popup_rect = D2D_RECT_F {
                        left: menu.rect.left,
                        top,
                        right: menu.rect.right,
                        bottom: top + total_h,
                    };
                    self.open_dropdown_rect = Some(popup_rect);
                    let popup_rr = D2D1_ROUNDED_RECT {
                        rect: popup_rect,
                        radiusX: 10.0,
                        radiusY: 10.0,
                    };
                    self.rt.FillRoundedRectangle(&popup_rr, &menu_b);
                    self.rt.DrawRoundedRectangle(&popup_rr, &border_b, 1.0, None);
                    for (idx, (label, act, active)) in menu.items.iter().enumerate() {
                        let ry = popup_rect.top + pad + idx as f32 * row_h;
                        let item_r = D2D_RECT_F {
                            left: popup_rect.left + 4.0,
                            top: ry,
                            right: popup_rect.right - 4.0,
                            bottom: ry + row_h,
                        };
                        self.zones.push(HitZone {
                            rect: item_r,
                            action: *act,
                        });
                        if self.hovered == Some(*act) || *active {
                            let ir = D2D1_ROUNDED_RECT {
                                rect: item_r,
                                radiusX: 6.0,
                                radiusY: 6.0,
                            };
                            self.rt.FillRoundedRectangle(&ir, &hover_b);
                        }
                        if *active {
                            let bar = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: item_r.left + 2.0,
                                    top: item_r.top + 8.0,
                                    right: item_r.left + 5.0,
                                    bottom: item_r.bottom - 8.0,
                                },
                                radiusX: 1.5,
                                radiusY: 1.5,
                            };
                            self.rt.FillRoundedRectangle(&bar, &green_b);
                        }
                        draw_text(
                            &self.rt,
                            &self.row_title_fmt,
                            label,
                            D2D_RECT_F {
                                left: item_r.left + 14.0,
                                top: item_r.top,
                                right: item_r.right - 12.0,
                                bottom: item_r.bottom,
                            },
                            if menu.enabled { &fg_b } else { &muted_b },
                        );
                    }
                }
                }
            }

            if let Some(fi) = self.focus_idx {
                if let Some(z) = self.zones.get(fi) {
                    let focus_r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: (z.rect.left - 1.5).max(1.5),
                            top: (z.rect.top - 1.5).max(1.5),
                            right: (z.rect.right + 1.5).min(WIN_W - 1.5),
                            bottom: (z.rect.bottom + 1.5).min(WIN_H - 1.5),
                        },
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.DrawRoundedRectangle(&focus_r, &green_b, 2.0, None);
                }
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_dropdown_field(
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    w: f32,
    id: DropdownId,
    selected_label: &str,
    items: &[(&'static str, Action, bool)],
    open_dropdown: Option<DropdownId>,
    hovered: Option<Action>,
    enabled: bool,
    zones: &mut Vec<HitZone>,
    pending_dropdown: &mut Option<OpenDropdownMenu>,
    title_fmt: &IDWriteTextFormat,
    icon_fmt: &IDWriteTextFormat,
    card_b: &ID2D1SolidColorBrush,
    hover_b: &ID2D1SolidColorBrush,
    border_b: &ID2D1SolidColorBrush,
    accent_b: &ID2D1SolidColorBrush,
    fg_b: &ID2D1SolidColorBrush,
    muted_b: &ID2D1SolidColorBrush,
) -> f32 {
    let field_h = 42.0_f32;
    let rect = D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + field_h,
    };
    let act = Action::ToggleDropdown(id);
    let is_open = enabled && open_dropdown == Some(id);
    if enabled {
        zones.push(HitZone { rect, action: act });
    }
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: 8.0,
        radiusY: 8.0,
    };
    rt.FillRoundedRectangle(
        &rr,
        if is_open || (enabled && hovered == Some(act)) {
            hover_b
        } else {
            card_b
        },
    );
    rt.DrawRoundedRectangle(
        &rr,
        if is_open { accent_b } else { border_b },
        if is_open { 1.5 } else { 1.0 },
        None,
    );
    draw_text(
        rt,
        title_fmt,
        selected_label,
        D2D_RECT_F {
            left: x + 14.0,
            top: y,
            right: x + w - 38.0,
            bottom: y + field_h,
        },
        if enabled { fg_b } else { muted_b },
    );
    draw_text(
        rt,
        icon_fmt,
        if is_open { "\u{E70E}" } else { "\u{E70D}" },
        D2D_RECT_F {
            left: x + w - 34.0,
            top: y,
            right: x + w - 10.0,
            bottom: y + field_h,
        },
        if enabled { muted_b } else { border_b },
    );
    if is_open {
        *pending_dropdown = Some(OpenDropdownMenu {
            rect,
            items: items.to_vec(),
            enabled,
        });
    }
    field_h
}

unsafe fn draw_card(
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fill: &ID2D1SolidColorBrush,
    border: &ID2D1SolidColorBrush,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        radiusX: 10.0,
        radiusY: 10.0,
    };
    rt.FillRoundedRectangle(&rr, fill);
    rt.DrawRoundedRectangle(&rr, border, 1.0, None);
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_switch(
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    on: bool,
    on_b: &ID2D1SolidColorBrush,
    off_b: &ID2D1SolidColorBrush,
    thumb_on_b: &ID2D1SolidColorBrush,
    thumb_off_b: &ID2D1SolidColorBrush,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x,
            top: y,
            right: x + 36.0,
            bottom: y + 20.0,
        },
        radiusX: 10.0,
        radiusY: 10.0,
    };
    rt.FillRoundedRectangle(&rr, if on { on_b } else { off_b });
    let cx = if on { x + 26.0 } else { x + 10.0 };
    rt.FillEllipse(
        &D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: y + 10.0 },
            radiusX: 7.0,
            radiusY: 7.0,
        },
        if on { thumb_on_b } else { thumb_off_b },
    );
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
        D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_NONE,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

/// Maps `settings_opacity` (clamped to `20..=100`) to a normalized `0.0..=1.0` fraction.
fn settings_opacity_fraction(opacity: u8) -> f32 {
    ((opacity.clamp(20, 100) - 20) as f32) / 80.0
}

/// Returns a >= 3:1 contrast scrollbar thumb color for dark/light surfaces, boosted while scrolling.
fn scrollbar_thumb_color(dark: bool, active: bool) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    if dark {
        if active {
            rgba(0.86, 0.88, 0.92, 0.92)
        } else {
            rgba(0.74, 0.76, 0.80, 0.80)
        }
    } else if active {
        rgba(0.20, 0.22, 0.26, 0.92)
    } else {
        rgba(0.32, 0.34, 0.38, 0.80)
    }
}

/// Builds the 6.0 DIP wide rounded-pill geometry for the content area scrollbar thumb.
fn scrollbar_thumb_rect(w: f32, ty: f32, thumb_h: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: w - 10.0,
            top: ty,
            right: w - 4.0,
            bottom: ty + thumb_h,
        },
        radiusX: 3.0,
        radiusY: 3.0,
    }
}

/// Converts a horizontal pointer position inside `[left, right]` into an integer slider value
/// clamped to `[min_val, max_val]`.
fn slider_value_u8(dx: f32, left: f32, right: f32, min_val: u8, max_val: u8) -> u8 {
    let span = (right - left).max(1.0);
    let frac = ((dx - left) / span).clamp(0.0, 1.0);
    let lo = min_val.min(max_val) as f32;
    let hi = min_val.max(max_val) as f32;
    (lo + frac * (hi - lo)).round() as u8
}

/// Centers a window of size `(win_w, win_h)` inside `mon`, clamped to monitor bounds.
fn centered_window_origin(mon: RECT, win_w: i32, win_h: i32) -> (i32, i32) {
    let mw = mon.right - mon.left;
    let mh = mon.bottom - mon.top;
    let x = (mon.left + (mw - win_w) / 2).clamp(mon.left, (mon.right - win_w).max(mon.left));
    let y = (mon.top + (mh - win_h) / 2).clamp(mon.top, (mon.bottom - win_h).max(mon.top));
    (x, y)
}

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
        WM_CLOSE => {
            let _ = KillTimer(hwnd, TIMER_SETTINGS_ANIM);
            let _ = ShowWindow(hwnd, SW_HIDE);
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.scroll_anim_running = false;
                        st.open_dropdown = None;
                        st.open_dropdown_rect = None;
                        st.confirm_reset = false;
                        st.confirm_quit = false;
                        let _ = st.rt.Resize(&D2D_SIZE_U {
                            width: 1,
                            height: 1,
                        });
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_SETTINGS_ANIM {
                SETTINGS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let now = Instant::now();
                            let dt = now
                                .duration_since(st.last_anim_tick)
                                .as_secs_f32()
                                .clamp(0.001, 0.05);
                            st.last_anim_tick = now;
                            let diff = st.target_scroll_y - st.scroll_y;
                            if diff.abs() > 0.35 {
                                let k = 1.0 - (-18.0 * dt).exp();
                                st.scroll_y =
                                    (st.scroll_y + diff * k).clamp(0.0, st.max_scroll);
                                st.request_paint();
                            } else {
                                st.scroll_y = st.target_scroll_y.clamp(0.0, st.max_scroll);
                                st.stop_scroll_anim();
                                st.request_paint();
                            }
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let closed_dd = SETTINGS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.open_dropdown.take().is_some() {
                                st.open_dropdown_rect = None;
                                st.request_paint();
                                return true;
                            }
                        }
                    }
                    false
                });
                if closed_dd {
                    return LRESULT(0);
                }
                let _ = KillTimer(hwnd, TIMER_SETTINGS_ANIM);
                let _ = ShowWindow(hwnd, SW_HIDE);
                SETTINGS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.scroll_anim_running = false;
                            st.confirm_reset = false;
                            st.confirm_quit = false;
                            st.focus_idx = None;
                            let _ = st.rt.Resize(&D2D_SIZE_U {
                                width: 1,
                                height: 1,
                            });
                        }
                    }
                });
            } else {
                let shift_down = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                let mut deferred: Option<DeferredSettingsOp> = None;
                SETTINGS_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            match vk {
                                x if x == VK_TAB.0 => {
                                    let len = st.zones.len();
                                    if len > 0 {
                                        st.focus_idx = Some(match st.focus_idx {
                                            None => if shift_down { len - 1 } else { 0 },
                                            Some(i) if shift_down => if i == 0 { len - 1 } else { i - 1 },
                                            Some(i) => (i + 1) % len,
                                        });
                                        st.request_paint();
                                    }
                                }
                                x if x == VK_RETURN.0 || x == VK_SPACE.0 => {
                                    if let Some(fi) = st.focus_idx {
                                        if let Some(act) = st.zones.get(fi).map(|z| z.action) {
                                            deferred = st.apply_action(act);
                                        }
                                    }
                                }
                                0x31 => {
                                    st.tab = Tab::General;
                                    st.focus_idx = None;
                                    st.scroll_y = 0.0;
                                    st.target_scroll_y = 0.0;
                                    st.stop_scroll_anim();
                                    st.request_paint();
                                }
                                0x32 => {
                                    st.tab = Tab::Appearance;
                                    st.focus_idx = None;
                                    st.scroll_y = 0.0;
                                    st.target_scroll_y = 0.0;
                                    st.stop_scroll_anim();
                                    st.request_paint();
                                }
                                0x33 => {
                                    st.tab = Tab::Modules;
                                    st.focus_idx = None;
                                    st.scroll_y = 0.0;
                                    st.target_scroll_y = 0.0;
                                    st.stop_scroll_anim();
                                    st.request_paint();
                                }
                                0x34 => {
                                    st.tab = Tab::About;
                                    st.focus_idx = None;
                                    st.scroll_y = 0.0;
                                    st.target_scroll_y = 0.0;
                                    st.stop_scroll_anim();
                                    st.request_paint();
                                }
                                x if x == VK_UP.0 || x == VK_DOWN.0 || x == 0x21 || x == 0x22 => {
                                    if let (Some(fi), true) = (st.focus_idx, x == VK_UP.0 || x == VK_DOWN.0) {
                                        let len = st.zones.len();
                                        if len > 0 {
                                            st.focus_idx = Some(if x == VK_DOWN.0 {
                                                (fi + 1) % len
                                            } else if fi == 0 {
                                                len - 1
                                            } else {
                                                fi - 1
                                            });
                                            st.request_paint();
                                            return;
                                        }
                                    }
                                    let delta = match vk {
                                        x if x == VK_UP.0 => -52.0,
                                        x if x == VK_DOWN.0 => 52.0,
                                        0x21 => -200.0,
                                        _ => 200.0,
                                    };
                                    let next = (st.target_scroll_y + delta).clamp(0.0, st.max_scroll);
                                    if (next - st.target_scroll_y).abs() > 0.5 {
                                        st.target_scroll_y = next;
                                        st.start_scroll_anim();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                });
                if let Some(op) = deferred {
                    execute_deferred_settings_op(op);
                }
            }
            return LRESULT(0);
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: loword(lparam.0 as usize) as i32,
                y: hiword(lparam.0 as usize) as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let is_caption = SETTINGS_STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        let sc = st.scale();
                        let dx = pt.x as f32 / sc;
                        let dy = pt.y as f32 / sc;
                        return dy <= TITLE_H && dx < (WIN_W - 48.0);
                    }
                }
                false
            });
            return LRESULT(if is_caption {
                HTCAPTION as isize
            } else {
                HTCLIENT as isize
            });
        }
        WM_DPICHANGED => {
            let new_dpi = (loword(wparam.0) as f32).max(96.0);
            let suggested = *(lparam.0 as *const RECT);
            let px_w = (suggested.right - suggested.left).max(200);
            let px_h = (suggested.bottom - suggested.top).max(200);
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.dpi = new_dpi;
                        st.px_w = px_w as u32;
                        st.px_h = px_h as u32;
                        st.rt.SetDpi(new_dpi, new_dpi);
                        let _ = st.rt.Resize(&D2D_SIZE_U {
                            width: px_w as u32,
                            height: px_h as u32,
                        });
                    }
                }
            });
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                suggested.left,
                suggested.top,
                px_w,
                px_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_PAINT => {
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam.0);
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.open_dropdown.take().is_some() {
                            st.request_paint();
                            return;
                        }
                        if st.max_scroll > 0.0 {
                            let step = -(delta as f32 / 120.0) * 56.0;
                            let next = (st.target_scroll_y + step).clamp(0.0, st.max_scroll);
                            if (next - st.target_scroll_y).abs() > 0.5
                                || (next - st.scroll_y).abs() > 0.5
                            {
                                st.target_scroll_y = next;
                                st.start_scroll_anim();
                            }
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
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.focus_idx = None;
                        let sc = st.scale();
                        let dx = px / sc;
                        let dy = py / sc;
                        let clip_top = TITLE_H + 46.0;
                        let clip_bot = WIN_H - 10.0;
                        let in_content_clip = dx > SIDEBAR_W && (clip_top..=clip_bot).contains(&dy);
                        if in_content_clip && st.open_dropdown.is_none() {
                            if let Some(r) = st.opacity_slider_rect {
                                if r.bottom > clip_top
                                    && r.top < clip_bot
                                    && dx >= r.left - 12.0
                                    && dx <= r.right + 12.0
                                    && dy >= (r.top - 8.0).max(clip_top)
                                    && dy <= (r.bottom + 8.0).min(clip_bot)
                                {
                                    st.dragging_opacity = true;
                                    captured = true;
                                    let op = slider_value_u8(dx, r.left, r.right, 0, 100);
                                    st.cfg.glass_opacity = op;
                                    st.post_live_opacity(op);
                                    st.request_paint();
                                }
                            }
                            if !captured {
                                if let Some(r) = st.settings_slider_rect {
                                    if r.bottom > clip_top
                                        && r.top < clip_bot
                                        && dx >= r.left - 12.0
                                        && dx <= r.right + 12.0
                                        && dy >= (r.top - 8.0).max(clip_top)
                                        && dy <= (r.bottom + 8.0).min(clip_bot)
                                    {
                                        st.dragging_settings_opacity = true;
                                        captured = true;
                                        st.cfg.settings_opacity =
                                            slider_value_u8(dx, r.left, r.right, 20, 100);
                                        st.request_paint();
                                    }
                                }
                            }
                        }
                        if !captured {
                            let hit = st.hit_test(dx, dy);
                            if st.open_dropdown.is_some()
                                && !matches!(hit, Some(Action::ToggleDropdown(_)))
                                && !st.open_dropdown_rect.is_some_and(|dr| {
                                    dx >= dr.left && dx <= dr.right && dy >= dr.top && dy <= dr.bottom
                                })
                            {
                                st.open_dropdown = None;
                                st.pressed = None;
                                st.request_paint();
                            } else {
                                st.pressed = hit;
                            }
                        } else {
                            st.pressed = None;
                        }
                    }
                }
            });
            if captured {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.dragging_opacity || st.dragging_settings_opacity {
                            st.dragging_opacity = false;
                            st.dragging_settings_opacity = false;
                            st.notify_owner();
                            st.request_paint();
                        }
                        st.pressed = None;
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            SETTINGS_STATE.with(|cell| {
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
                        if st.dragging_opacity {
                            if let Some(r) = st.opacity_slider_rect {
                                let op = slider_value_u8(dx, r.left, r.right, 0, 100);
                                if op != st.cfg.glass_opacity {
                                    st.cfg.glass_opacity = op;
                                    st.post_live_opacity(op);
                                    st.request_paint();
                                }
                            }
                            return;
                        }
                        if st.dragging_settings_opacity {
                            if let Some(r) = st.settings_slider_rect {
                                let op = slider_value_u8(dx, r.left, r.right, 20, 100);
                                if op != st.cfg.settings_opacity {
                                    st.cfg.settings_opacity = op;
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
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            SETTINGS_STATE.with(|cell| {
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
        WM_LBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut was_dragging = false;
            let mut deferred: Option<DeferredSettingsOp> = None;
            SETTINGS_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.dragging_opacity || st.dragging_settings_opacity {
                            st.dragging_opacity = false;
                            st.dragging_settings_opacity = false;
                            was_dragging = true;
                            st.notify_owner();
                            st.request_paint();
                            return;
                        }
                        let sc = st.scale();
                        let pressed = st.pressed.take();
                        if let Some(act) = st.hit_test(px / sc, py / sc) {
                            if pressed == Some(act) {
                                deferred = st.apply_action(act);
                            }
                        }
                    }
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
            }
            if let Some(op) = deferred {
                execute_deferred_settings_op(op);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn execute_deferred_settings_op(op: DeferredSettingsOp) {
    match op {
        DeferredSettingsOp::Hide(h) => {
            let _ = ShowWindow(h, SW_HIDE);
        }
        DeferredSettingsOp::OpenUri(uri) => {
            open_uri(&uri);
        }
        DeferredSettingsOp::RestoreExplorer => {
            taskbar_native::restore_native_taskbar();
            let explorer = std::env::var("WINDIR")
                .map(|w| std::path::PathBuf::from(w).join("explorer.exe"))
                .unwrap_or_else(|_| std::path::PathBuf::from("explorer.exe"));
            let _ = std::process::Command::new(explorer).spawn();
        }
        DeferredSettingsOp::Quit(owner) => {
            if !owner.is_invalid() {
                let _ = PostMessageW(owner, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn ensure_init(owner_hwnd: HWND, notify_msg: u32, cfg: &Config, dark: bool) {
    if SETTINGS_STATE.with(|c| c.borrow().is_some()) {
        return;
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinySettingsWindowClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            w!("Configuración — TinyBar"),
            WS_POPUP,
            0,
            0,
            WIN_W as i32,
            WIN_H as i32,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let scale = dpi / 96.0;
        let px_w = (WIN_W * scale).round() as u32;
        let px_h = (WIN_H * scale).round() as u32;

        backdrop::apply_frosted_window_backdrop(hwnd, dark);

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
                width: px_w,
                height: px_h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let Ok(rt) = d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        // Keep physical window dimensions matched to the scaled render target from creation
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            px_w as i32,
            px_h as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        rt.SetDpi(dpi, dpi);
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        let Ok(h1_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Display"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            20.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = h1_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = h1_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let Ok(section_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = section_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = section_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let Ok(row_title_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            13.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = row_title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = row_title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = row_title_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        let Ok(row_sub_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = row_sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = row_sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = row_sub_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        let Ok(pill_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            12.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = pill_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = pill_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = pill_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        let Ok(icon_fmt) = dwrite.CreateTextFormat(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            14.0,
            w!(""),
        ) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = icon_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        SETTINGS_STATE.with(|cell| {
            *cell.borrow_mut() = Some(SettingsState {
                hwnd,
                owner_hwnd,
                notify_msg,
                dpi,
                cfg: cfg.clone(),
                dark,
                startup: is_startup_enabled(),
                tab: Tab::General,
                scroll_y: 0.0,
                target_scroll_y: 0.0,
                scroll_anim_running: false,
                last_anim_tick: Instant::now(),
                max_scroll: 0.0,
                hovered: None,
                pressed: None,
                focus_idx: None,
                tracking_mouse: false,
                opacity_slider_rect: None,
                dragging_opacity: false,
                settings_slider_rect: None,
                dragging_settings_opacity: false,
                confirm_reset: false,
                confirm_quit: false,
                open_dropdown: None,
                open_dropdown_rect: None,
                zones: Vec::new(),
                d2d,
                _dwrite: dwrite,
                rt,
                px_w,
                px_h,
                h1_fmt,
                section_fmt,
                row_title_fmt,
                row_sub_fmt,
                pill_fmt,
                icon_fmt,
            });
        });
    }
}

pub fn open(owner_hwnd: HWND, notify_msg: u32, cfg: &Config, dark: bool) {
    ensure_init(owner_hwnd, notify_msg, cfg, dark);
    let show_params: Option<(HWND, i32, i32)> = SETTINGS_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        st.cfg = cfg.clone();
        st.dark = dark;
        st.confirm_reset = false;
        st.confirm_quit = false;
        st.open_dropdown = None;
        st.open_dropdown_rect = None;
        st.hovered = None;
        st.pressed = None;
        st.dragging_opacity = false;
        st.dragging_settings_opacity = false;
        st.stop_scroll_anim();
        st.startup = is_startup_enabled();
        unsafe {
            let dpi = (GetDpiForWindow(st.hwnd) as f32).max(96.0);
            let scale = dpi / 96.0;
            let px_w = (WIN_W * scale).round() as i32;
            let px_h = (WIN_H * scale).round() as i32;
            st.dpi = dpi;
            st.px_w = px_w as u32;
            st.px_h = px_h as u32;
            st.rt.SetDpi(dpi, dpi);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w as u32,
                height: px_h as u32,
            });
            Some((st.hwnd, px_w, px_h))
        }
    });

    if let Some((hwnd, px_w, px_h)) = show_params {
        unsafe {
            backdrop::apply_frosted_window_backdrop(hwnd, dark);
            if !IsWindowVisible(hwnd).as_bool() {
                let mut cur = POINT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur);
                let mon = taskbar_native::monitor_rect_at(cur.x, cur.y);
                let (x, y) = centered_window_origin(mon, px_w, px_h);
                let _ = SetWindowPos(hwnd, HWND_TOP, x, y, px_w, px_h, SWP_SHOWWINDOW);
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            // Briefly pulse TOPMOST -> NOTOPMOST so an already-open Settings window rises
            // above other apps (e.g. Chrome) even if TinyStart just hid and yielded focus.
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let fg = GetForegroundWindow();
            let fg_thread = if fg.is_invalid() {
                0
            } else {
                GetWindowThreadProcessId(fg, None)
            };
            let cur_thread = GetCurrentThreadId();
            let attached = fg_thread != 0
                && fg_thread != cur_thread
                && AttachThreadInput(cur_thread, fg_thread, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = AttachThreadInput(cur_thread, fg_thread, false);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

pub fn sync_theme(dark: bool) {
    SETTINGS_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.dark = dark;
                unsafe {
                    if IsWindowVisible(st.hwnd).as_bool() {
                        backdrop::apply_frosted_window_backdrop(st.hwnd, dark);
                        st.request_paint();
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tab_metadata_complete() {
        let tabs = Tab::all();
        assert_eq!(tabs.len(), 4);
        assert_eq!(tabs[0].label(), "General");
        assert_eq!(tabs[1].label(), "Apariencia");
        assert_eq!(tabs[2].label(), "Módulos");
        assert_eq!(tabs[3].label(), "Acerca de");
        for tab in tabs {
            assert!(!tab.glyph().is_empty());
            assert!(!tab.label().is_empty());
        }
    }

    #[test]
    fn test_settings_opacity_fraction_clamps() {
        assert!((settings_opacity_fraction(0) - 0.0).abs() < 1e-6);
        assert!((settings_opacity_fraction(20) - 0.0).abs() < 1e-6);
        assert!((settings_opacity_fraction(60) - 0.5).abs() < 1e-6);
        assert!((settings_opacity_fraction(100) - 1.0).abs() < 1e-6);
        assert!((settings_opacity_fraction(255) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_slider_value_u8_ranges_and_bounds() {
        assert_eq!(slider_value_u8(0.0, 100.0, 300.0, 0, 100), 0);
        assert_eq!(slider_value_u8(100.0, 100.0, 300.0, 0, 100), 0);
        assert_eq!(slider_value_u8(200.0, 100.0, 300.0, 0, 100), 50);
        assert_eq!(slider_value_u8(400.0, 100.0, 300.0, 0, 100), 100);
        // Settings opacity range (20..=100)
        assert_eq!(slider_value_u8(100.0, 100.0, 300.0, 20, 100), 20);
        assert_eq!(slider_value_u8(200.0, 100.0, 300.0, 20, 100), 60);
        assert_eq!(slider_value_u8(300.0, 100.0, 300.0, 20, 100), 100);
        // Degenerate zero-width slider must not divide by zero or panic
        assert_eq!(slider_value_u8(150.0, 100.0, 100.0, 20, 100), 100);
    }

    #[test]
    fn test_centered_window_origin() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(centered_window_origin(mon, 760, 640), (580, 220));
        // Secondary monitor with negative coordinates
        let sec = RECT {
            left: -1920,
            top: 100,
            right: 0,
            bottom: 1180,
        };
        assert_eq!(centered_window_origin(sec, 760, 640), (-1340, 320));
        // Window larger than monitor clamps cleanly to monitor top-left
        let tiny = RECT {
            left: 50,
            top: 40,
            right: 450,
            bottom: 340,
        };
        assert_eq!(centered_window_origin(tiny, 950, 800), (50, 40));
    }

    #[test]
    fn test_loword_hiword_signed_coords() {
        let packed = (((-12i16 as u16) as usize) << 16) | ((640i16 as u16) as usize);
        assert_eq!(loword(packed), 640);
        assert_eq!(hiword(packed), -12);
    }

    #[test]
    fn test_scrollbar_thumb_geometry_and_wcag_contrast() {
        let rr = scrollbar_thumb_rect(760.0, 120.0, 80.0);
        assert!((rr.rect.right - rr.rect.left - 6.0).abs() < 1e-4);
        assert!((rr.radiusX - 3.0).abs() < 1e-4);
        assert!((rr.radiusY - 3.0).abs() < 1e-4);

        let blend = |fg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
                     bg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F| {
            let a = fg.a;
            rgba(
                fg.r * a + bg.r * (1.0 - a),
                fg.g * a + bg.g * (1.0 - a),
                fg.b * a + bg.b * (1.0 - a),
                1.0,
            )
        };

        let dark_bg = rgba(0.15, 0.16, 0.18, 1.0);
        let light_bg = rgba(0.955, 0.96, 0.975, 1.0);
        for active in [false, true] {
            let d_thumb = blend(scrollbar_thumb_color(true, active), dark_bg);
            assert!(
                crate::theme::contrast_ratio(d_thumb, dark_bg) >= 3.0,
                "dark scrollbar contrast below 3:1 (active={active})"
            );
            let l_thumb = blend(scrollbar_thumb_color(false, active), light_bg);
            assert!(
                crate::theme::contrast_ratio(l_thumb, light_bg) >= 3.0,
                "light scrollbar contrast below 3:1 (active={active})"
            );
        }
    }
}