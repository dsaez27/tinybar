#![windows_subsystem = "windows"]
#![allow(clippy::missing_const_for_thread_local)]

mod backdrop;
mod calendar;
mod config;
mod icons;
mod layout;
mod menu;
mod preview;
mod quick_settings;
mod renderer;
mod settings_ui;
mod start_menu;
mod system_info;
mod taskbar_native;
mod theme;
mod tooltip;
mod tray;
mod windows_track;

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SendInput, SetCapture, TrackMouseEvent, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY,
    VK_CONTROL, VK_LWIN, VK_RWIN, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, CS_HREDRAW, CS_VREDRAW, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY,
    EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, HHOOK, HWND_TOPMOST,
    IDC_ARROW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE,
    WM_ENDSESSION, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE, WM_PAINT, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use config::{Config, PinnedApp};
use layout::{compute_layout, hit_test, ComputedLayout, ElementKind};
use menu::{show_context_menu, MenuAction};
use renderer::{BarAnimState, Renderer};
use system_info::{
    adjust_volume, open_uri, poll_system_snapshot, show_desktop, SystemSnapshot,
};
use taskbar_native::{hide_native_taskbar, restore_native_taskbar, AppBarGuard};
use tray::{toggle_system_tray, TrayEntry};
use windows_track::{
    activate_app_item, close_window, collect_app_items, get_window_title, launch_exe, AppItem,
};

type StartToggleInfo = (
    i32,
    i32,
    i32,
    config::BackdropMaterial,
    config::AccentPreset,
    u8,
    bool,
    Vec<PinnedApp>,
    config::PalettePosition,
);

type CalToggleInfo = (
    i32,
    i32,
    i32,
    config::BackdropMaterial,
    config::AccentPreset,
    u8,
    bool,
);

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
const WM_APPBAR_CALLBACK: u32 = WM_APP + 1;
const WM_REFRESH_WINDOWS: u32 = WM_APP + 2;
const WM_TOGGLE_START: u32 = WM_APP + 3;
const WM_CONFIG_UPDATED: u32 = WM_APP + 4;
const WM_OPEN_SETTINGS: u32 = WM_APP + 5;
const WM_TRAY_ORDER_SAVED: u32 = WM_APP + 6;
const LLKHF_ALTDOWN_BIT: u32 = 0x20;
const TIMER_STATUS_ID: usize = 1;
const TIMER_ANIM_ID: usize = 2;
const TIMER_AUTOHIDE_ID: usize = 3;
const TIMER_REFRESH_ID: usize = 4;
const TIMER_PREVIEW_ID: usize = 5;
const APP_DRAG_THRESHOLD_DIP: f32 = 6.0;
const VK_MASK_KEY: u16 = 0xE8; // Unassigned virtual key to suppress native Start on solo Win tap

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static WIN_COMBO_USED: AtomicBool = AtomicBool::new(false);

struct AppState {
    hwnd: HWND,
    dpi: f32,
    cfg: Config,
    dark: bool,
    appbar: AppBarGuard,
    renderer: Renderer,
    apps: Vec<AppItem>,
    pinned_tray: Vec<TrayEntry>,
    sys: SystemSnapshot,
    layout: ComputedLayout,
    win_x: i32,
    win_y: i32,
    base_y: i32,
    win_w_px: i32,
    win_h_px: i32,
    win_w_dip: f32,
    win_h_dip: f32,
    hovered: Option<ElementKind>,
    tracking_mouse: bool,
    pressed_app: Option<usize>,
    press_x_dip: f32,
    dragging_app: Option<usize>,
    active_monitor: RECT,
    status_ticks: u32,
    anim: BarAnimState,
    anim_running: bool,
    last_anim_tick: Instant,
    bar_hidden: bool,
    fullscreen_hidden: bool,
    hide_progress: f32,
    mouse_away_since: Option<Instant>,
    menu_open: bool,
    cleaned_up: bool,
    hooks: Vec<HWINEVENTHOOK>,
    kb_hook: Option<HHOOK>,
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

impl AppState {
    fn refresh_all(&mut self) {
        self.apps = collect_app_items(self.hwnd, &self.cfg.pinned);
        let tray_cnt = if self.cfg.modules.system_tray {
            self.pinned_tray = tray::collect_pinned_tray_entries(&self.cfg.pinned_tray);
            tray::count_active_tray_apps()
        } else {
            self.pinned_tray.clear();
            0
        };
        self.renderer.clear_stale_icons(&self.apps, &self.pinned_tray);
        self.sys = poll_system_snapshot(self.cfg.clock_24h, tray_cnt);
        self.relayout_and_reposition();
        self.request_paint();
    }

    fn refresh_windows_only(&mut self) {
        if self.dragging_app.is_some() {
            return;
        }
        if self.cfg.replace_native_taskbar {
            taskbar_native::ensure_native_taskbar_hidden();
        }
        self.apps = collect_app_items(self.hwnd, &self.cfg.pinned);
        self.renderer.clear_stale_icons(&self.apps, &self.pinned_tray);
        self.sync_fullscreen_visibility();
        self.relayout_and_reposition();
        self.request_paint();
    }

    fn sync_fullscreen_visibility(&mut self) {
        let is_fs = !self.menu_open
            && !tray::is_open()
            && !calendar::is_open()
            && !quick_settings::is_open()
            && taskbar_native::is_foreground_fullscreen(self.hwnd, self.active_monitor);
        if is_fs != self.fullscreen_hidden {
            self.fullscreen_hidden = is_fs;
            unsafe {
                if is_fs {
                    tooltip::hide();
                    preview::hide();
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                } else {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
            }
        } else if is_fs {
            // Defensively keep bar hidden if any message/reposition tried to reveal it
            unsafe {
                if windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool() {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
        }
    }

    fn refresh_status_only(&mut self) {
        if self.cfg.replace_native_taskbar {
            taskbar_native::ensure_native_taskbar_hidden();
        }
        self.sync_fullscreen_visibility();
        self.status_ticks = self.status_ticks.wrapping_add(1);
        // Check background tray count every 3 seconds so `^` auto-hides/shows cleanly with ~0% CPU
        let prev_pinned_tray_len = self.pinned_tray.len();
        let tray_cnt = if self.cfg.modules.system_tray && self.status_ticks.is_multiple_of(3) {
            self.pinned_tray = tray::collect_pinned_tray_entries(&self.cfg.pinned_tray);
            tray::count_active_tray_apps()
        } else {
            self.sys.tray_count
        };
        let next = poll_system_snapshot(self.cfg.clock_24h, tray_cnt);
        let pinned_tray_changed = self.pinned_tray.len() != prev_pinned_tray_len;
        if next != self.sys || pinned_tray_changed {
            let layout_changed = pinned_tray_changed
                || (next.battery.is_some() != self.sys.battery.is_some())
                || ((next.tray_count > 0) != (self.sys.tray_count > 0));
            self.sys = next;
            if layout_changed {
                self.relayout_and_reposition();
            }
            self.request_paint();
        }
    }

    fn update_hover_tooltip(&self) {
        let Some(kind) = self.hovered else {
            tooltip::hide();
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_PREVIEW_ID);
            }
            if !preview::is_cursor_inside() {
                preview::hide();
            }
            return;
        };
        let Some(item) = self.layout.items.iter().find(|i| i.kind == kind) else {
            tooltip::hide();
            return;
        };

        // If hovering a running app, schedule a live DWM window thumbnail preview (260ms)
        if let ElementKind::App(idx) = kind {
            if let Some(app) = self.apps.get(idx) {
                if app.hwnd.is_some() {
                    tooltip::hide();
                    unsafe {
                        SetTimer(self.hwnd, TIMER_PREVIEW_ID, 260, None);
                    }
                    return;
                }
            }
        }
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_PREVIEW_ID);
        }
        preview::hide();
        let label = match kind {
            ElementKind::Start => "Inicio".to_string(),
            ElementKind::App(idx) => {
                if let Some(app) = self.apps.get(idx) {
                    let clean_name = clean_app_display_name(app);
                    if app.all_hwnds.len() > 1 {
                        format!("{} ({})", clean_name, app.all_hwnds.len())
                    } else {
                        clean_name
                    }
                } else {
                    String::new()
                }
            }
            ElementKind::SystemTray => String::new(),
            ElementKind::PinnedTray(idx) => self
                .pinned_tray
                .get(idx)
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            ElementKind::Volume => {
                if self.sys.volume.muted || self.sys.volume.percent == 0 {
                    "Silenciado".to_string()
                } else {
                    format!("Volumen {}%", self.sys.volume.percent)
                }
            }
            ElementKind::Network => match self.sys.network {
                system_info::NetworkState::Connected => "Internet conectado".to_string(),
                system_info::NetworkState::Disconnected => "Sin conexión".to_string(),
            },
            ElementKind::Battery => {
                if let Some(b) = self.sys.battery {
                    if b.charging {
                        format!("Batería {}% (Cargando)", b.percent)
                    } else {
                        format!("Batería {}%", b.percent)
                    }
                } else {
                    String::new()
                }
            }
            ElementKind::Clock => format!("{}  ·  {}", self.sys.time_str, self.sys.date_str),
            ElementKind::ShowDesktop => "Mostrar escritorio".to_string(),
            ElementKind::Separator => String::new(),
        };

        if label.is_empty() {
            tooltip::hide();
            return;
        }
        let sc = self.scale();
        let center_x_px = self.win_x + ((item.x + item.width * 0.5) * sc).round() as i32;
        tooltip::show(
            &label,
            center_x_px,
            self.win_y,
            self.cfg.material,
            self.cfg.glass_opacity,
            self.dark,
        );
    }

    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn apply_theme_and_backdrop(&mut self) {
        self.dark = backdrop::is_dark_mode();
        backdrop::set_blur_level(self.cfg.blur_level);
        backdrop::apply_backdrop(
            self.hwnd,
            self.cfg.material,
            self.cfg.mode,
            self.dark,
            self.cfg.glass_opacity,
        );
        start_menu::sync_theme(
            self.cfg.material,
            self.cfg.accent,
            self.cfg.glass_opacity,
            self.dark,
        );
        tray::sync_theme(
            self.cfg.material,
            self.cfg.accent,
            self.cfg.glass_opacity,
            self.dark,
        );
        calendar::sync_theme(
            self.cfg.material,
            self.cfg.accent,
            self.cfg.glass_opacity,
            self.dark,
        );
        quick_settings::sync_theme(
            self.cfg.material,
            self.cfg.accent,
            self.cfg.glass_opacity,
            self.dark,
        );
    }

    fn relayout_and_reposition(&mut self) {
        self.dpi = unsafe { (GetDpiForWindow(self.hwnd) as f32).max(96.0) };
        let sc = self.scale();
        let h_dip = self.cfg.height.clamp(30, 64) as f32;
        let h_px = (h_dip * sc).round() as i32;
        let margin_px = (self.cfg.floating_margin as f32 * sc).round() as i32;

        // First measure natural compact width in logical DIPs
        let measured = compute_layout(
            &self.cfg,
            &self.apps,
            self.pinned_tray.len(),
            &self.sys,
            self.win_w_dip.max(260.0),
            h_dip,
        );
        let desired_w_px = (measured.content_width * sc).ceil() as i32;

        let hide_travel = self.hide_travel_px();
        let hide_offset = (self.hide_progress * hide_travel as f32).round() as i32;

        let (x, y, w_px, new_h_px) = self.appbar.update_position(
            self.cfg.mode,
            h_px,
            margin_px,
            desired_w_px,
            self.cfg.compact_width,
            self.cfg.auto_hide,
            hide_offset,
            self.active_monitor,
            self.fullscreen_hidden,
        );

        let size_changed = w_px != self.win_w_px || new_h_px != self.win_h_px;
        self.win_x = x;
        self.win_y = y;
        self.base_y = y - hide_offset;
        self.win_w_px = w_px;
        self.win_h_px = new_h_px;
        self.win_w_dip = w_px as f32 / sc;
        self.win_h_dip = new_h_px as f32 / sc;

        if size_changed {
            self.renderer.resize(w_px as u32, new_h_px as u32, self.dpi);
        }

        self.layout = compute_layout(
            &self.cfg,
            &self.apps,
            self.pinned_tray.len(),
            &self.sys,
            self.win_w_dip,
            self.win_h_dip,
        );
    }

    fn request_paint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn paint(&mut self) {
        self.renderer.render(
            &self.cfg,
            self.dark,
            self.win_w_dip,
            self.win_h_dip,
            &self.layout,
            &self.apps,
            &self.pinned_tray,
            &self.sys,
            &self.anim,
        );
    }

    fn start_anim(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            self.last_anim_tick = Instant::now();
            unsafe {
                SetTimer(self.hwnd, TIMER_ANIM_ID, 8, None);
            }
        }
    }

    fn hide_travel_px(&self) -> i32 {
        let sc = self.scale();
        let margin_px = if self.cfg.mode == config::BarMode::Floating {
            (self.cfg.floating_margin as f32 * sc).round() as i32
        } else {
            0
        };
        self.win_h_px.max(36) + margin_px + 4
    }

    fn sync_autohide_timer(&mut self) {
        unsafe {
            if self.cfg.auto_hide {
                SetTimer(self.hwnd, TIMER_AUTOHIDE_ID, 80, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_AUTOHIDE_ID);
                self.bar_hidden = false;
                self.hide_progress = 0.0;
                self.mouse_away_since = None;
            }
        }
    }

    fn poll_autohide(&mut self) {
        if !self.cfg.auto_hide {
            return;
        }
        // Never hide while System Tray, Calendar, Preview, or Context Menu is open.
        // (The command palette is independent: the bar may hide behind it.)
        if self.menu_open
            || tray::is_open()
            || calendar::is_open()
            || quick_settings::is_open()
            || preview::is_open()
        {
            self.mouse_away_since = None;
            if self.bar_hidden {
                self.bar_hidden = false;
                self.start_anim();
            }
            return;
        }

        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let hmon_cursor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi_cur = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon_cursor, &mut mi_cur).as_bool() {
                let c = mi_cur.rcMonitor;
                let near_cursor_bottom = pt.y >= c.bottom - 6 && pt.x >= c.left && pt.x <= c.right;
                if near_cursor_bottom && c != self.active_monitor {
                    // Multi-monitor follow (macOS Dock style): move bar to the monitor whose bottom edge was touched
                    self.active_monitor = c;
                    self.relayout_and_reposition();
                }
            }

            let (mon_left, mon_right, mon_bottom) = (
                self.active_monitor.left,
                self.active_monitor.right,
                self.active_monitor.bottom,
            );
            let near_bottom = pt.x >= mon_left
                && pt.x <= mon_right
                && pt.y >= mon_bottom - 6
                && pt.y <= mon_bottom;
            let over_bar = pt.x >= self.win_x - 8
                && pt.x <= self.win_x + self.win_w_px + 8
                && pt.y >= self.base_y - 12
                && pt.y <= mon_bottom;

            if self.bar_hidden {
                if near_bottom {
                    self.bar_hidden = false;
                    self.mouse_away_since = None;
                    self.start_anim();
                }
            } else if over_bar || near_bottom {
                self.mouse_away_since = None;
            } else {
                let since = *self.mouse_away_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_millis() >= 420 {
                    tooltip::hide();
                    self.hovered = None;
                    self.bar_hidden = true;
                    self.start_anim();
                }
            }
        }
    }

    fn step_anim(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_anim_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_anim_tick = now;
        let mut keep_going = self.anim.step(dt, &self.layout, &self.apps, self.hovered);

        // Smooth auto-hide vertical slide animation
        let target_hide = if self.cfg.auto_hide && self.bar_hidden {
            1.0_f32
        } else {
            0.0_f32
        };
        if (target_hide - self.hide_progress).abs() > 0.004 {
            let speed = 1.0 - (-18.0 * dt).exp();
            self.hide_progress += (target_hide - self.hide_progress) * speed;
            keep_going = true;
        } else if (target_hide - self.hide_progress).abs() > 0.0 {
            self.hide_progress = target_hide;
        }

        let desired_y = self.base_y + (self.hide_progress * self.hide_travel_px() as f32).round() as i32;
        if desired_y != self.win_y {
            self.win_y = desired_y;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    self.win_x,
                    self.win_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }

        self.request_paint();
        if !keep_going && self.anim_running {
            self.anim_running = false;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_ANIM_ID);
            }
        }
    }

    fn handle_menu_action(&mut self, action: MenuAction) {
        match action {
            MenuAction::None => return,
            MenuAction::SetMaterial(mat) => {
                self.cfg.material = mat;
                self.apply_theme_and_backdrop();
            }
            MenuAction::SetBlur(blur) => {
                self.cfg.blur_level = blur;
                if self.cfg.material != config::BackdropMaterial::Glass {
                    self.cfg.material = config::BackdropMaterial::Glass;
                }
                self.apply_theme_and_backdrop();
            }
            MenuAction::SetOpacity(op) => {
                self.cfg.glass_opacity = op.min(100);
                self.apply_theme_and_backdrop();
            }
            MenuAction::SetMode(mode) => {
                self.cfg.mode = mode;
                self.apply_theme_and_backdrop();
                self.relayout_and_reposition();
            }
            MenuAction::ToggleCompactWidth => {
                self.cfg.compact_width = !self.cfg.compact_width;
                self.relayout_and_reposition();
            }
            MenuAction::ToggleAutoHide => {
                self.cfg.auto_hide = !self.cfg.auto_hide;
                self.sync_autohide_timer();
                self.relayout_and_reposition();
            }
            MenuAction::PinOrUnpinApp(icon_key) => {
                if let Some(app) = self.apps.iter().find(|a| a.icon_key == icon_key).cloned() {
                    if app.is_pinned {
                        let lower = app.exe_path.to_lowercase();
                        self.cfg
                            .pinned
                            .retain(|p| p.exe_path.to_lowercase() != lower);
                    } else if !app.exe_path.is_empty()
                        && !app
                            .exe_path
                            .to_lowercase()
                            .ends_with("\\applicationframehost.exe")
                    {
                        let name = std::path::Path::new(&app.exe_path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or(&app.title)
                            .to_string();
                        self.cfg.pinned.push(PinnedApp {
                            name,
                            exe_path: app.exe_path,
                        });
                    }
                    self.refresh_windows_only();
                }
            }
            MenuAction::CloseApp(hwnds) => {
                for h in hwnds {
                    close_window(h);
                }
                return;
            }
            MenuAction::OpenSettings => {
                settings_ui::open(self.hwnd, WM_CONFIG_UPDATED, &self.cfg, self.dark);
                return;
            }
            MenuAction::OpenConfig => {
                let _ = self.cfg.save();
                let path = Config::config_path();
                if let Some(s) = path.to_str() {
                    open_uri(s);
                }
                return;
            }
            MenuAction::Quit => {
                unsafe {
                    let _ = PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return;
            }
        }
        let _ = self.cfg.save();
        self.request_paint();
    }

    fn cleanup(&mut self) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_STATUS_ID);
            let _ = KillTimer(self.hwnd, TIMER_ANIM_ID);
            let _ = KillTimer(self.hwnd, TIMER_AUTOHIDE_ID);
            let _ = KillTimer(self.hwnd, TIMER_REFRESH_ID);
            let _ = KillTimer(self.hwnd, TIMER_PREVIEW_ID);
            preview::hide();
            tooltip::hide();
            for hook in self.hooks.drain(..) {
                let _ = UnhookWinEvent(hook);
            }
            if let Some(kb) = self.kb_hook.take() {
                let _ = UnhookWindowsHookEx(kb);
            }
        }
        self.appbar.unregister();
        if taskbar_native::is_native_hidden() {
            restore_native_taskbar();
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only react to top-level window object events (OBJID_WINDOW = 0)
    if id_object != 0 || hwnd.is_invalid() {
        return;
    }
    // Zero-frame suppression: if Explorer tries to show Shell_TrayWnd, disable & hide immediately!
    if taskbar_native::is_native_tray_hwnd(hwnd) {
        taskbar_native::suppress_tray_hwnd_now(hwnd);
        return;
    }
    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
    if main_raw != 0 && !REFRESH_PENDING.swap(true, Ordering::AcqRel) {
        let main_hwnd = HWND(main_raw as *mut std::ffi::c_void);
        if hwnd != main_hwnd {
            let _ = PostMessageW(main_hwnd, WM_REFRESH_WINDOWS, WPARAM(0), LPARAM(0));
        } else {
            REFRESH_PENDING.store(false, Ordering::Release);
        }
    }
}

pub fn request_open_settings() {
    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
    if main_raw != 0 {
        let main_hwnd = HWND(main_raw as *mut std::ffi::c_void);
        unsafe {
            let _ = PostMessageW(main_hwnd, WM_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
        if !injected {
            let vk = kb.vkCode as u16;
            let is_win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
            let msg = wparam.0 as u32;

            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                // Guard against stuck WIN_DOWN after Win+L lock screen or UAC prompt
                if WIN_DOWN.load(Ordering::SeqCst)
                    && GetAsyncKeyState(VK_LWIN.0 as i32) >= 0
                    && GetAsyncKeyState(VK_RWIN.0 as i32) >= 0
                {
                    WIN_DOWN.store(false, Ordering::SeqCst);
                    WIN_COMBO_USED.store(false, Ordering::SeqCst);
                }
                // Alt+Space toggles the Command Palette (TinyStart) like Raycast/Spotlight
                let alt_down = (kb.flags.0 & LLKHF_ALTDOWN_BIT) != 0;
                if vk == VK_SPACE.0
                    && alt_down
                    && !WIN_DOWN.load(Ordering::SeqCst)
                    && GetAsyncKeyState(VK_CONTROL.0 as i32) >= 0
                {
                    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
                    if main_raw != 0 {
                        // Mask Alt so releasing it never focuses the previous app's menu bar
                        let mask_inputs = [
                            INPUT {
                                r#type: INPUT_KEYBOARD,
                                Anonymous: INPUT_0 {
                                    ki: KEYBDINPUT {
                                        wVk: VIRTUAL_KEY(VK_MASK_KEY),
                                        ..Default::default()
                                    },
                                },
                            },
                            INPUT {
                                r#type: INPUT_KEYBOARD,
                                Anonymous: INPUT_0 {
                                    ki: KEYBDINPUT {
                                        wVk: VIRTUAL_KEY(VK_MASK_KEY),
                                        dwFlags: KEYEVENTF_KEYUP,
                                        ..Default::default()
                                    },
                                },
                            },
                        ];
                        SendInput(&mask_inputs, size_of::<INPUT>() as i32);
                        let main_hwnd = HWND(main_raw as *mut std::ffi::c_void);
                        let _ = PostMessageW(main_hwnd, WM_TOGGLE_START, WPARAM(0), LPARAM(0));
                        return LRESULT(1);
                    }
                }
                if is_win {
                    if !WIN_DOWN.swap(true, Ordering::SeqCst) {
                        WIN_COMBO_USED.store(false, Ordering::SeqCst);
                    }
                } else if WIN_DOWN.load(Ordering::SeqCst) {
                    // User pressed Win + another key (e.g., Win+E, Win+D, Win+Shift+S): let shortcut work!
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                }
            } else if (msg == WM_KEYUP || msg == WM_SYSKEYUP) && is_win {
                let was_down = WIN_DOWN.swap(false, Ordering::SeqCst);
                let combo = WIN_COMBO_USED.swap(false, Ordering::SeqCst);
                if was_down && !combo {
                    // Mask solo Win tap with unassigned key so Windows suppresses native Start Menu
                    // without leaving Win key stuck, then toggle TinyStart.
                    let mask_inputs = [
                        INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(VK_MASK_KEY),
                                    ..Default::default()
                                },
                            },
                        },
                        INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(VK_MASK_KEY),
                                    dwFlags: KEYEVENTF_KEYUP,
                                    ..Default::default()
                                },
                            },
                        },
                    ];
                    SendInput(&mask_inputs, size_of::<INPUT>() as i32);

                    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
                    if main_raw != 0 {
                        let main_hwnd = HWND(main_raw as *mut std::ffi::c_void);
                        let _ = PostMessageW(main_hwnd, WM_TOGGLE_START, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn install_keyboard_hook() -> Option<HHOOK> {
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0).ok() }
}

fn install_win_event_hooks() -> Vec<HWINEVENTHOOK> {
    let mut hooks = Vec::new();
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY),
        (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
        (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
    ];
    unsafe {
        for (min_ev, max_ev) in ranges {
            let h = SetWinEventHook(
                min_ev,
                max_ev,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if !h.is_invalid() {
                hooks.push(h);
            }
        }
    }
    hooks
}

fn clean_app_display_name(app: &AppItem) -> String {
    if !app.exe_path.is_empty() {
        if let Some(stem) = std::path::Path::new(&app.exe_path)
            .file_stem()
            .and_then(|s| s.to_str())
        {
            return match stem.to_lowercase().as_str() {
                "windowsterminal" | "wt" => "Terminal".to_string(),
                "code" => "VS Code".to_string(),
                "msedge" => "Edge".to_string(),
                "chrome" => "Chrome".to_string(),
                "brave" => "Brave".to_string(),
                "firefox" => "Firefox".to_string(),
                "explorer" => "Explorador".to_string(),
                "notepad" => "Bloc de notas".to_string(),
                "spotify" => "Spotify".to_string(),
                "discord" => "Discord".to_string(),
                "arke" => "Arke".to_string(),
                "applicationframehost" => app.title.clone(),
                other => {
                    let mut chars = other.chars();
                    match chars.next() {
                        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                        None => app.title.clone(),
                    }
                }
            };
        }
    }
    app.title.clone()
}

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        // Keep Mica / Mica Alt active visually even when another app is focused
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = windows::Win32::Graphics::Gdi::ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_REFRESH_WINDOWS => {
            // Coalesce rapid WinEvent bursts (e.g. browser title updates) into a single 45ms refresh
            SetTimer(hwnd, TIMER_REFRESH_ID, 45, None);
            return LRESULT(0);
        }
        WM_TOGGLE_START => {
            let mut start_info: Option<StartToggleInfo> = None;
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        // The palette is an independent centered overlay: it does
                        // not need (or wake) the bar, hidden or not.
                        let anchor_x = if st.cfg.compact_width || st.cfg.mode == config::BarMode::Floating {
                            st.win_x + st.win_w_px / 2
                        } else {
                            st.win_x + (220.0 * st.scale()).round() as i32
                        };
                        start_info = Some((
                            anchor_x,
                            st.base_y,
                            st.cfg.height,
                            st.cfg.material,
                            st.cfg.accent,
                            st.cfg.glass_opacity,
                            st.dark,
                            st.cfg.pinned.clone(),
                            st.cfg.palette_position,
                        ));
                    }
                }
            });
            if let Some((ax, bar_y, bar_h, mat, acc, op, dark, pinned, pos)) = start_info {
                start_menu::toggle(ax, bar_y, bar_h, mat, acc, op, dark, &pinned, pos);
            }
            return LRESULT(0);
        }
        WM_OPEN_SETTINGS => {
            let mut open_info: Option<(Config, bool)> = None;
            STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        open_info = Some((st.cfg.clone(), st.dark));
                    }
                }
            });
            if let Some((cfg, dark)) = open_info {
                settings_ui::open(hwnd, WM_CONFIG_UPDATED, &cfg, dark);
            }
            return LRESULT(0);
        }
        WM_CONFIG_UPDATED => {
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let prev_replace = st.cfg.replace_native_taskbar;
                        st.cfg = Config::load();
                        if st.cfg.replace_native_taskbar && !prev_replace {
                            hide_native_taskbar();
                        } else if !st.cfg.replace_native_taskbar && prev_replace {
                            restore_native_taskbar();
                        }
                        st.sync_autohide_timer();
                        st.apply_theme_and_backdrop();
                        st.refresh_all();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TRAY_ORDER_SAVED => {
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let reloaded = Config::load();
                        st.cfg.tray_order = reloaded.tray_order;
                        st.cfg.pinned_tray = reloaded.pinned_tray;
                        st.refresh_all();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_STATUS_ID {
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.refresh_status_only();
                        }
                    }
                });
            } else if wparam.0 == TIMER_ANIM_ID {
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.step_anim();
                        }
                    }
                });
            } else if wparam.0 == TIMER_AUTOHIDE_ID {
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.poll_autohide();
                        }
                    }
                });
            } else if wparam.0 == TIMER_REFRESH_ID {
                let _ = KillTimer(hwnd, TIMER_REFRESH_ID);
                REFRESH_PENDING.store(false, Ordering::Release);
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.refresh_windows_only();
                        }
                    }
                });
            } else if wparam.0 == TIMER_PREVIEW_ID {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
                type PreviewReq = (
                    Vec<(HWND, String)>,
                    i32,
                    i32,
                    config::BackdropMaterial,
                    u8,
                    bool,
                );
                let mut preview_req: Option<PreviewReq> = None;
                STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            if st.dragging_app.is_none() && !st.menu_open {
                                if let Some(ElementKind::App(idx)) = st.hovered {
                                    if let (Some(app), Some(item)) = (
                                        st.apps.get(idx),
                                        st.layout
                                            .items
                                            .iter()
                                            .find(|i| i.kind == ElementKind::App(idx)),
                                    ) {
                                        let fallback_name = clean_app_display_name(app);
                                        let targets: Vec<(HWND, String)> = app
                                            .all_hwnds
                                            .iter()
                                            .map(|&h| {
                                                let t = get_window_title(h);
                                                let lbl = if t.is_empty() {
                                                    fallback_name.clone()
                                                } else {
                                                    t
                                                };
                                                (h, lbl)
                                            })
                                            .collect();
                                        if !targets.is_empty() {
                                            let sc = st.scale();
                                            let cx = st.win_x
                                                + ((item.x + item.width * 0.5) * sc).round()
                                                    as i32;
                                            preview_req = Some((
                                                targets,
                                                cx,
                                                st.win_y,
                                                st.cfg.material,
                                                st.cfg.glass_opacity,
                                                st.dark,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
                if let Some((targets, cx, top_y, mat, op, dark)) = preview_req {
                    preview::show_windows(&targets, cx, top_y, mat, op, dark);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            tooltip::hide();
            preview::hide();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut captured = false;
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let dx = px / sc;
                        let dy = py / sc;
                        if let Some(ElementKind::App(idx)) = hit_test(&st.layout, dx, dy) {
                            st.pressed_app = Some(idx);
                            st.press_x_dip = dx;
                            st.dragging_app = None;
                            captured = true;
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
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.pressed_app = None;
                        st.dragging_app = None;
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            STATE.with(|cell| {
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

                        if let Some(pressed) = st.pressed_app {
                            if st.dragging_app.is_none()
                                && (dx - st.press_x_dip).abs() >= APP_DRAG_THRESHOLD_DIP
                            {
                                st.dragging_app = Some(pressed);
                                tooltip::hide();
                                preview::hide();
                            }
                            if let Some(cur_idx) = st.dragging_app {
                                // Find closest App slot horizontally
                                let target_idx = st
                                    .layout
                                    .items
                                    .iter()
                                    .filter_map(|it| match it.kind {
                                        ElementKind::App(i) => {
                                            let center = it.x + it.width * 0.5;
                                            Some((i, (dx - center).abs()))
                                        }
                                        _ => None,
                                    })
                                    .min_by(|a, b| a.1.total_cmp(&b.1))
                                    .map(|(i, _)| i);

                                if let Some(ti) = target_idx {
                                    if ti != cur_idx
                                        && cur_idx < st.apps.len()
                                        && ti < st.apps.len()
                                        && st.apps[cur_idx].is_pinned == st.apps[ti].is_pinned
                                    {
                                        let from_key = st.apps[cur_idx].icon_key.clone();
                                        let to_key = st.apps[ti].icon_key.clone();
                                        let is_pinned = st.apps[cur_idx].is_pinned;
                                        let moved = st.apps.remove(cur_idx);
                                        st.apps.insert(ti, moved);
                                        if is_pinned {
                                            if cur_idx < st.cfg.pinned.len()
                                                && ti < st.cfg.pinned.len()
                                            {
                                                let pm = st.cfg.pinned.remove(cur_idx);
                                                st.cfg.pinned.insert(ti, pm);
                                            }
                                        } else {
                                            windows_track::reorder_unpinned(&from_key, &to_key);
                                        }
                                        st.dragging_app = Some(ti);
                                        st.hovered = Some(ElementKind::App(ti));
                                        st.relayout_and_reposition();
                                        st.start_anim();
                                        st.request_paint();
                                    }
                                }
                                return;
                            }
                        }

                        let next = hit_test(&st.layout, dx, dy);
                        if next != st.hovered {
                            st.hovered = next;
                            st.update_hover_tooltip();
                            st.start_anim();
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            tooltip::hide();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            if !preview::is_cursor_inside() {
                preview::hide();
            }
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        if st.dragging_app.is_none() && st.hovered.is_some() {
                            st.hovered = None;
                            st.start_anim();
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            tooltip::hide();
            preview::hide();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;

            let was_dragging = STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let dragged = st.dragging_app.is_some();
                        st.pressed_app = None;
                        st.dragging_app = None;
                        if dragged {
                            let _ = st.cfg.save();
                            return true;
                        }
                    }
                }
                false
            });
            if was_dragging {
                return LRESULT(0);
            }
            type TrayInfo = (
                i32,
                i32,
                config::BackdropMaterial,
                config::AccentPreset,
                u8,
                bool,
            );
            let mut tray_info: Option<TrayInfo> = None;
            let mut cal_info: Option<CalToggleInfo> = None;
            let mut start_info: Option<StartToggleInfo> = None;
            let mut app_to_activate: Option<AppItem> = None;
            let mut pinned_tray_to_activate: Option<TrayEntry> = None;
            let mut clicked_kind: Option<ElementKind> = None;

            STATE.with(|cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    let sc = st.scale();
                    clicked_kind = hit_test(&st.layout, px / sc, py / sc);
                    if let Some(ElementKind::Start) = clicked_kind {
                        let anchor_x = if st.cfg.compact_width || st.cfg.mode == config::BarMode::Floating {
                            st.win_x + st.win_w_px / 2
                        } else {
                            st.win_x + (220.0 * sc).round() as i32
                        };
                        start_info = Some((
                            anchor_x,
                            st.base_y,
                            st.cfg.height,
                            st.cfg.material,
                            st.cfg.accent,
                            st.cfg.glass_opacity,
                            st.dark,
                            st.cfg.pinned.clone(),
                            st.cfg.palette_position,
                        ));
                    } else if let Some(ElementKind::App(idx)) = clicked_kind {
                        app_to_activate = st.apps.get(idx).cloned();
                    } else if let Some(ElementKind::SystemTray) = clicked_kind {
                        tray_info = Some((
                            st.win_x + px as i32,
                            st.win_y,
                            st.cfg.material,
                            st.cfg.accent,
                            st.cfg.glass_opacity,
                            st.dark,
                        ));
                    } else if let Some(ElementKind::PinnedTray(idx)) = clicked_kind {
                        pinned_tray_to_activate = st.pinned_tray.get(idx).cloned();
                    } else if let Some(ElementKind::Clock) = clicked_kind {
                        cal_info = Some((
                            st.win_x + px as i32,
                            st.win_y,
                            st.cfg.height,
                            st.cfg.material,
                            st.cfg.accent,
                            st.cfg.glass_opacity,
                            st.dark,
                        ));
                    }
                }
            });

            match clicked_kind {
                Some(ElementKind::Start) => {
                    if let Some((ax, bar_y, bar_h, mat, acc, op, dark, pinned, pos)) = start_info {
                        start_menu::toggle(ax, bar_y, bar_h, mat, acc, op, dark, &pinned, pos);
                    }
                }
                Some(ElementKind::App(_)) => {
                    if let Some(app) = app_to_activate {
                        activate_app_item(&app);
                    }
                }
                Some(ElementKind::SystemTray) => {
                    if let Some((ax, bar_y, mat, acc, op, dark)) = tray_info {
                        toggle_system_tray(hwnd, WM_TRAY_ORDER_SAVED, ax, bar_y, mat, acc, op, dark);
                    }
                }
                Some(ElementKind::PinnedTray(_)) => {
                    if let Some(entry) = pinned_tray_to_activate {
                        tray::activate_tray_entry_pub(&entry);
                    }
                }
                Some(ElementKind::Volume)
                | Some(ElementKind::Network)
                | Some(ElementKind::Battery) => {
                    type QsReq = (
                        i32,
                        i32,
                        config::BackdropMaterial,
                        config::AccentPreset,
                        u8,
                        bool,
                        SystemSnapshot,
                    );
                    let mut qs_info: Option<QsReq> = None;
                    STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            if let Some(st) = b.as_ref() {
                                qs_info = Some((
                                    st.win_x + px as i32,
                                    st.win_y,
                                    st.cfg.material,
                                    st.cfg.accent,
                                    st.cfg.glass_opacity,
                                    st.dark,
                                    st.sys.clone(),
                                ));
                            }
                        }
                    });
                    if let Some((ax, bar_y, mat, acc, op, dark, sys)) = qs_info {
                        quick_settings::toggle(
                            hwnd,
                            WM_OPEN_SETTINGS,
                            ax,
                            bar_y,
                            mat,
                            acc,
                            op,
                            dark,
                            &sys,
                        );
                    }
                }
                Some(ElementKind::Clock) => {
                    if let Some((ax, bar_y, bar_h, mat, acc, op, dark)) = cal_info {
                        calendar::toggle(ax, bar_y, bar_h, mat, acc, op, dark);
                    }
                }
                Some(ElementKind::ShowDesktop) => {
                    show_desktop();
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut exe_to_launch: Option<String> = None;
            STATE.with(|cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    let sc = st.scale();
                    if let Some(ElementKind::App(idx)) = hit_test(&st.layout, px / sc, py / sc) {
                        if let Some(app) = st.apps.get(idx) {
                            if !app.exe_path.is_empty() {
                                exe_to_launch = Some(app.exe_path.clone());
                            }
                        }
                    }
                }
            });
            if let Some(exe) = exe_to_launch {
                launch_exe(&exe);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam.0);
            let step = if delta > 0 { 4 } else { -4 };
            let over_vol = STATE.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|st| st.hovered == Some(ElementKind::Volume))
                    .unwrap_or(false)
            });
            if over_vol {
                adjust_volume(step);
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.refresh_status_only();
                        st.update_hover_tooltip();
                    }
                });
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            tooltip::hide();
            preview::hide();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;

            // Clone config & target app and release RefCell borrow BEFORE nested menu loop!
            let mut pinned_tray_menu_target: Option<TrayEntry> = None;
            let menu_ctx: Option<(Config, Option<AppItem>)> = STATE.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return None;
                };
                let st = borrow.as_mut()?;
                st.menu_open = true;
                let sc = st.scale();
                let hit = hit_test(&st.layout, px / sc, py / sc);
                if let Some(ElementKind::PinnedTray(idx)) = hit {
                    pinned_tray_menu_target = st.pinned_tray.get(idx).cloned();
                    return None;
                }
                let app_target = match hit {
                    Some(ElementKind::App(idx)) => st.apps.get(idx).cloned(),
                    _ => None,
                };
                Some((st.cfg.clone(), app_target))
            });

            if let Some(entry) = pinned_tray_menu_target {
                tray::open_pinned_tray_menu(hwnd, &entry, WM_TRAY_ORDER_SAVED);
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.menu_open = false;
                        }
                    }
                });
                return LRESULT(0);
            }

            if let Some((cfg_copy, app_target)) = menu_ctx {
                let action = show_context_menu(hwnd, &cfg_copy, app_target.as_ref());
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.menu_open = false;
                            st.handle_menu_action(action);
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as f32).max(96.0);
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.dpi = new_dpi;
                        st.relayout_and_reposition();
                        st.request_paint();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_APPBAR_CALLBACK => {
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.relayout_and_reposition();
                        st.request_paint();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED | WM_DISPLAYCHANGE => {
            theme::invalidate_accent_cache();
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if msg == WM_DISPLAYCHANGE {
                            st.active_monitor = taskbar_native::monitor_rect_at(
                                st.win_x + 10,
                                st.win_y + 10,
                            );
                        }
                        st.apply_theme_and_backdrop();
                        st.relayout_and_reposition();
                        st.request_paint();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_CLOSE | WM_ENDSESSION => {
            if msg == WM_ENDSESSION && wparam.0 == 0 {
                return LRESULT(0);
            }
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.cleanup();
                    }
                }
            });
            if msg == WM_CLOSE {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_DESTROY => {
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(mut st) = b.take() {
                        st.cleanup();
                    }
                }
            });
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn main() {
    // CLI escape hatch: `tinybar.exe --restore` immediately restores native Windows taskbar
    if std::env::args().any(|a| a == "--restore") {
        restore_native_taskbar();
        return;
    }

    // Panic hook: NEVER leave the user without a taskbar
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_native_taskbar();
        default_hook(info);
    }));

    unsafe {
        // Enable Per-Monitor DPI Awareness V2 FIRST so Direct2D renders at native HiDPI pixels
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Single-instance guard
        let _mutex = CreateMutexW(None, false, w!("Local\\TinyBarSingleInstanceMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyBarWindowClass");

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let cfg = Config::load();
        let init_w = 420;
        let init_h = cfg.height.clamp(28, 60);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class_name,
            w!("TinyBar"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            init_w,
            init_h,
            None,
            None,
            hinstance,
            None,
        ) else {
            CoUninitialize();
            return;
        };

        MAIN_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let dark = backdrop::is_dark_mode();
        backdrop::set_blur_level(cfg.blur_level);
        backdrop::apply_backdrop(hwnd, cfg.material, cfg.mode, dark, cfg.glass_opacity);

        if cfg.replace_native_taskbar {
            hide_native_taskbar();
        }

        let appbar = AppBarGuard::new(hwnd, WM_APPBAR_CALLBACK);
        let Ok(renderer) = Renderer::new(hwnd, init_w as u32, init_h as u32, dpi) else {
            restore_native_taskbar();
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
            return;
        };

        let init_tray = if cfg.modules.system_tray {
            tray::count_active_tray_apps()
        } else {
            0
        };
        let init_pinned_tray = if cfg.modules.system_tray {
            tray::collect_pinned_tray_entries(&cfg.pinned_tray)
        } else {
            Vec::new()
        };
        let sys = poll_system_snapshot(cfg.clock_24h, init_tray);
        let apps = collect_app_items(hwnd, &cfg.pinned);
        let layout = compute_layout(
            &cfg,
            &apps,
            init_pinned_tray.len(),
            &sys,
            init_w as f32,
            init_h as f32,
        );
        let hooks = install_win_event_hooks();
        let kb_hook = install_keyboard_hook();

        let mut state = AppState {
            hwnd,
            dpi,
            cfg,
            dark,
            appbar,
            renderer,
            apps,
            pinned_tray: init_pinned_tray,
            sys,
            layout,
            win_x: 0,
            win_y: 0,
            base_y: 0,
            win_w_px: init_w,
            win_h_px: init_h,
            win_w_dip: init_w as f32,
            win_h_dip: init_h as f32,
            hovered: None,
            tracking_mouse: false,
            pressed_app: None,
            press_x_dip: 0.0,
            dragging_app: None,
            active_monitor: RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            },
            status_ticks: 0,
            anim: BarAnimState::default(),
            anim_running: false,
            last_anim_tick: Instant::now(),
            bar_hidden: false,
            fullscreen_hidden: false,
            hide_progress: 0.0,
            mouse_away_since: None,
            menu_open: false,
            cleaned_up: false,
            hooks,
            kb_hook,
        };
        state.sync_autohide_timer();
        state.refresh_all();

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        // 1-second timer only for clock / battery / network updates (0% idle CPU)
        SetTimer(hwnd, TIMER_STATUS_ID, 1000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if taskbar_native::is_native_hidden() {
            restore_native_taskbar();
        }
        CoUninitialize();
        std::process::exit(0);
    }
}
