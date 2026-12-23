#![windows_subsystem = "windows"]
#![allow(clippy::missing_const_for_thread_local)]

mod anim;
mod backdrop;
mod calendar;
mod config;
mod icons;
mod layout;
mod menu;
mod peek;
mod preview;
mod qs_backend;
mod quick_settings;
mod renderer;
mod settings_ui;
mod snap;
mod start_menu;
mod system_info;
mod taskbar_native;
mod theme;
mod tooltip;
mod tray;
mod windows_track;

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::time::Instant;

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT,
    RECT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    WaitForMultipleObjects, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SendInput, SetCapture, TrackMouseEvent, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY,
    VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows,
    GetClassNameW, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId,
    KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer,
    SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    CS_HREDRAW, CS_VREDRAW, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MOVESIZESTART, HHOOK, HWND_TOPMOST, IDC_ARROW, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, MSG, SHOW_WINDOW_CMD, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT,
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
    adjust_volume, poll_system_snapshot, show_desktop, SystemSnapshot,
};
use taskbar_native::{
    hide_native_taskbar, restore_native_taskbar, AppBarGuard, PendingBarPosition,
};
use tray::{toggle_system_tray, TrayEntry};
use windows_track::{
    activate_app_item, close_window, collect_app_items, get_window_title, launch_exe,
    launch_exe_admin, open_file_location, AppItem,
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
const WM_MOUSEACTIVATE: u32 = 0x0021;
const MA_NOACTIVATE: isize = 3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
const WM_REFRESH_WINDOWS: u32 = WM_APP + 2;
const WM_TOGGLE_START: u32 = WM_APP + 3;
const WM_CONFIG_UPDATED: u32 = WM_APP + 4;
const WM_OPEN_SETTINGS: u32 = WM_APP + 5;
const WM_TRAY_ORDER_SAVED: u32 = WM_APP + 6;
const WM_STATUS_CHANGED: u32 = WM_APP + 12;
const WM_POWERBROADCAST: u32 = 0x0218;
const LLKHF_ALTDOWN_BIT: u32 = 0x20;
const TIMER_STATUS_ID: usize = 1;
const TIMER_ANIM_ID: usize = 2;
const TIMER_AUTOHIDE_ID: usize = 3;
const TIMER_REFRESH_ID: usize = 4;
const TIMER_PREVIEW_ID: usize = 5;
const TIMER_PEEK_ID: usize = 6;
const APP_DRAG_THRESHOLD_DIP: f32 = 6.0;
const AUTOHIDE_HIDE_DELAY_MS: u128 = 1100;
const VK_MASK_KEY: u16 = 0xFF; // Standard Windows shell mask key to suppress native Start on solo Win tap

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static HIJACK_ALT_SPACE: AtomicBool = AtomicBool::new(true);
static REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static WIN_COMBO_USED: AtomicBool = AtomicBool::new(false);
static SWALLOW_SPACE_UP: AtomicBool = AtomicBool::new(false);
static LAST_SPACE_SWALLOW_MS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct DeferredBarWin32 {
    pos: Option<PendingBarPosition>,
    show_cmd: Option<(HWND, SHOW_WINDOW_CMD)>,
    hide_overlays: bool,
}

impl DeferredBarWin32 {
    fn apply(self) {
        if self.hide_overlays {
            tooltip::hide();
            preview::hide();
            peek::cancel_immediate();
        }
        if let Some((hwnd, cmd)) = self.show_cmd {
            unsafe {
                let _ = ShowWindow(hwnd, cmd);
            }
        }
        if let Some(pos) = self.pos {
            let bar_hwnd = pos.hwnd;
            pos.apply();
            // Keep Aero Peek behind TinyBar and any open context menu above the bar.
            peek::keep_below(bar_hwnd);
            menu::raise_if_open();
        }
    }
}

struct HoverTooltipShow {
    text: String,
    anchor_x: i32,
    bar_top_y: i32,
    material: config::BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
    arm_desktop_peek: bool,
}

enum HoverUiCmd {
    /// Pointer left the hovered item: grace-hide the tooltip and clear the preview timer.
    Leave,
    /// Running app hovered: hide the tooltip and arm the 260 ms window preview.
    ShowPreview,
    ShowTooltip(HoverTooltipShow),
    HideTooltip,
}

/// Applies a hover UI command outside any `STATE` borrow (Invariant 1: these Win32 calls can
/// dispatch synchronous messages).
fn apply_hover_ui_cmd(hwnd: HWND, cmd: HoverUiCmd) {
    match cmd {
        HoverUiCmd::Leave => {
            tooltip::hide_soon();
            unsafe {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
                let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            }
            if !preview::is_cursor_inside() {
                preview::hide_soon();
            }
            peek::end();
        }
        HoverUiCmd::ShowPreview => {
            tooltip::hide();
            unsafe {
                let _ = KillTimer(hwnd, TIMER_PEEK_ID);
                SetTimer(hwnd, TIMER_PREVIEW_ID, 260, None);
            }
            peek::end();
        }
        HoverUiCmd::ShowTooltip(t) => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
                if t.arm_desktop_peek {
                    SetTimer(hwnd, TIMER_PEEK_ID, 450, None);
                } else {
                    let _ = KillTimer(hwnd, TIMER_PEEK_ID);
                }
            }
            if !t.arm_desktop_peek {
                peek::end();
            }
            preview::hide();
            tooltip::show(
                &t.text,
                t.anchor_x,
                t.bar_top_y,
                t.material,
                t.glass_opacity,
                t.dark,
            );
        }
        HoverUiCmd::HideTooltip => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            }
            peek::end();
            tooltip::hide();
        }
    }
}

enum DeferredMenuOp {
    OpenSettings(Config, bool),
    OpenTaskManager,
    LaunchExe(String),
    RunAsAdmin(String),
    OpenFileLocation(String),
    ShowDesktop,
    CloseWindows(Vec<HWND>),
}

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
    pressed_kind: Option<ElementKind>,
    tracking_mouse: bool,
    pressed_app: Option<usize>,
    press_x_dip: f32,
    dragging_app: Option<usize>,
    active_monitor: RECT,
    anim: BarAnimState,
    anim_running: bool,
    last_anim_tick: Instant,
    bar_hidden: bool,
    fullscreen_hidden: bool,
    hide_progress: f32,
    mouse_away_since: Option<Instant>,
    suppress_peek_until_leave: bool,
    menu_open: bool,
    cleaned_up: bool,
    pending_win32: DeferredBarWin32,
    hooks: Vec<HWINEVENTHOOK>,
    kb_hook: Option<HHOOK>,
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn flush_bar_win32() {
    let ops = STATE.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut b| b.as_mut().map(|st| st.take_deferred_win32()))
    });
    if let Some(ops) = ops {
        ops.apply();
    }
}

unsafe fn dispatch_status_refresh(hwnd: HWND) {
    let mut hover_cmd: Option<HoverUiCmd> = None;
    STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                if st.refresh_status_only() {
                    hover_cmd = st.live_hover_refresh_cmd();
                }
            }
        }
    });
    if let Some(cmd) = hover_cmd {
        apply_hover_ui_cmd(hwnd, cmd);
    }
    flush_bar_win32();
}

impl AppState {
    fn take_deferred_win32(&mut self) -> DeferredBarWin32 {
        std::mem::take(&mut self.pending_win32)
    }
    fn refresh_all(&mut self) {
        self.apps = collect_app_items(self.hwnd, &self.cfg.pinned);
        let tray_cnt = if self.cfg.modules.system_tray {
            let (pinned, unpinned_cnt) = tray::collect_pinned_and_unpinned_count(
                &self.cfg.pinned_tray,
                &self.cfg.tray_order,
            );
            self.pinned_tray = pinned;
            unpinned_cnt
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
            let _ = taskbar_native::dismiss_native_start_menu_if_open();
        }
        let prev_active = self
            .apps
            .iter()
            .find(|a| a.is_active)
            .map(|a| a.icon_key.clone());
        self.apps = collect_app_items(self.hwnd, &self.cfg.pinned);
        let next_active = self
            .apps
            .iter()
            .find(|a| a.is_active)
            .map(|a| a.icon_key.clone());
        self.renderer.clear_stale_icons(&self.apps, &self.pinned_tray);
        self.sync_fullscreen_visibility();
        self.relayout_and_reposition();
        if !self.anim.active_ind_init || !system_info::animations_enabled() {
            self.anim.step(1.0, &self.layout, &self.apps, self.hovered);
        } else if prev_active != next_active {
            self.start_anim();
        }
        self.request_paint();
    }

    fn sync_fullscreen_visibility(&mut self) {
        // Standalone TinyStart (Win+Space) over a fullscreen app must never wake the hidden bar
        if self.fullscreen_hidden && start_menu::is_open() {
            return;
        }
        let is_fs = !self.menu_open
            && !tray::is_open()
            && !calendar::is_open()
            && !quick_settings::is_open()
            && taskbar_native::is_foreground_fullscreen(self.hwnd, self.active_monitor);
        if is_fs != self.fullscreen_hidden {
            self.fullscreen_hidden = is_fs;
            if is_fs {
                self.pending_win32.hide_overlays = true;
                self.pending_win32.show_cmd = Some((self.hwnd, SW_HIDE));
            } else {
                self.pending_win32.show_cmd = Some((self.hwnd, SW_SHOWNOACTIVATE));
            }
        } else if is_fs {
            // Defensively keep bar hidden if any message/reposition tried to reveal it
            unsafe {
                if windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool() {
                    self.pending_win32.show_cmd = Some((self.hwnd, SW_HIDE));
                }
            }
        }
    }

    fn tray_signature_hash(entries: &[tray::TrayEntry]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for e in entries {
            for b in e.exe_path.as_bytes().iter().chain(e.name.as_bytes()) {
                h ^= *b as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
            h ^= 0xff;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        h
    }

    fn refresh_status_only(&mut self) -> bool {
        if self.cfg.replace_native_taskbar {
            taskbar_native::ensure_native_taskbar_hidden();
            let _ = taskbar_native::dismiss_native_start_menu_if_open();
        } else {
            tray::ensure_proxy_topmost();
        }
        self.sync_fullscreen_visibility();
        let prev_pinned_len = self.pinned_tray.len();
        let prev_pinned_hash = Self::tray_signature_hash(&self.pinned_tray);
        let tray_cnt = if self.cfg.modules.system_tray {
            let (pinned, unpinned_cnt) = tray::collect_pinned_and_unpinned_count(
                &self.cfg.pinned_tray,
                &self.cfg.tray_order,
            );
            self.pinned_tray = pinned;
            unpinned_cnt
        } else {
            self.sys.tray_count
        };
        let next = poll_system_snapshot(self.cfg.clock_24h, tray_cnt);
        let pinned_len_changed = self.pinned_tray.len() != prev_pinned_len;
        let pinned_content_changed =
            pinned_len_changed || Self::tray_signature_hash(&self.pinned_tray) != prev_pinned_hash;
        if pinned_content_changed {
            self.renderer.clear_stale_icons(&self.apps, &self.pinned_tray);
        }
        let changed = next != self.sys || pinned_content_changed;
        if changed {
            let date_changed = next.date_str != self.sys.date_str;
            let layout_changed = pinned_len_changed
                || (next.battery.is_some() != self.sys.battery.is_some())
                || ((next.tray_count > 0) != (self.sys.tray_count > 0));
            self.sys = next;
            if layout_changed {
                self.relayout_and_reposition();
            }
            quick_settings::sync_snapshot(&self.sys);
            if date_changed {
                calendar::sync_date_if_open();
            }
            self.request_paint();
        }
        changed
    }

    /// After a live status update, revalidate the hovered item and refresh the tooltip when its
    /// text may have changed (clock minute rollover, volume, network, battery, pinned tray icon)
    /// or when the hovered element disappeared from the layout.
    fn live_hover_refresh_cmd(&mut self) -> Option<HoverUiCmd> {
        let kind = self.hovered?;
        if !self.layout.items.iter().any(|i| i.kind == kind) {
            self.hovered = None;
            self.start_anim();
            self.request_paint();
            return Some(HoverUiCmd::HideTooltip);
        }
        match kind {
            ElementKind::Volume
            | ElementKind::Network
            | ElementKind::Battery
            | ElementKind::Clock
            | ElementKind::PinnedTray(_) => Some(self.hover_ui_cmd()),
            _ => None,
        }
    }

    fn hover_ui_cmd(&self) -> HoverUiCmd {
        let Some(kind) = self.hovered else {
            return HoverUiCmd::Leave;
        };
        let Some(item) = self.layout.items.iter().find(|i| i.kind == kind) else {
            return HoverUiCmd::HideTooltip;
        };

        // If hovering a running app, schedule a live DWM window thumbnail preview (260ms)
        if let ElementKind::App(idx) = kind {
            if let Some(app) = self.apps.get(idx) {
                if app.hwnd.is_some() {
                    return HoverUiCmd::ShowPreview;
                }
            }
        }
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
            ElementKind::ShowDesktop => {
                if system_info::is_desktop_shown() {
                    "Mostrar ventanas abiertas".to_string()
                } else {
                    "Mostrar escritorio".to_string()
                }
            }
            ElementKind::Separator => String::new(),
        };

        if label.is_empty() {
            return HoverUiCmd::HideTooltip;
        }
        let arm_desktop_peek = matches!(kind, ElementKind::ShowDesktop)
            && self.cfg.desktop_peek
            && !self.suppress_peek_until_leave
            && label == "Mostrar escritorio";
        let sc = self.scale();
        let center_x_px = self.win_x + ((item.x + item.width * 0.5) * sc).round() as i32;
        HoverUiCmd::ShowTooltip(HoverTooltipShow {
            text: label,
            anchor_x: center_x_px,
            bar_top_y: self.win_y,
            material: self.cfg.material,
            glass_opacity: self.cfg.glass_opacity,
            dark: self.dark,
            arm_desktop_peek,
        })
    }

    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn apply_theme_and_backdrop(&mut self) {
        HIJACK_ALT_SPACE.store(self.cfg.hijack_alt_space, Ordering::Relaxed);
        self.dark = backdrop::is_dark_mode();
        backdrop::set_blur_level(self.cfg.blur_level);
        backdrop::set_blur_strength(self.cfg.blur_strength);
        backdrop::apply_backdrop(
            self.hwnd,
            self.cfg.material,
            self.cfg.mode,
            self.dark,
            self.cfg.glass_opacity,
        );
        start_menu::sync_sections(self.cfg.palette_sections);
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
        settings_ui::sync_theme(self.dark);
        snap::sync_theme(self.cfg.accent, self.dark);
        self.request_paint();
    }

    fn relayout_and_reposition(&mut self) {
        self.relayout_and_reposition_with_dpi(None);
    }

    fn relayout_and_reposition_with_dpi(&mut self, dpi_override: Option<f32>) {
        self.dpi = dpi_override
            .unwrap_or_else(|| unsafe { (GetDpiForWindow(self.hwnd) as f32).max(96.0) });
        let sc = self.scale();
        let h_dip = self.cfg.height.clamp(30, 64) as f32;
        let h_px = (h_dip * sc).round() as i32;
        let margin_px = (self.cfg.floating_margin as f32 * sc).round() as i32;

        // First measure natural compact width against the monitor's available width (not the
        // old potentially-narrow `self.win_w_dip`), so adding apps expands a compact dock cleanly
        // instead of prematurely shrinking icons down to 24px.
        let mon_avail_dip = ((self.active_monitor.right - self.active_monitor.left)
            .saturating_sub(if self.cfg.mode == config::BarMode::Floating {
                margin_px * 2
            } else {
                0
            }) as f32
            / sc)
            .max(260.0);
        let measured = compute_layout(
            &self.cfg,
            &self.apps,
            self.pinned_tray.len(),
            &self.sys,
            mon_avail_dip,
            h_dip,
        );
        let desired_w_px = (measured.content_width * sc).ceil() as i32;

        let hide_travel = self.hide_travel_px();
        let hide_offset = (self.hide_progress * hide_travel as f32).round() as i32;

        let pending_pos = self.appbar.update_position(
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
        let (x, y, w_px, new_h_px) = (pending_pos.x, pending_pos.y, pending_pos.w, pending_pos.h);
        self.pending_win32.pos = Some(pending_pos);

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
            self.hovered,
        );
    }

    fn start_anim(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            self.last_anim_tick = Instant::now();
            unsafe {
                SetTimer(self.hwnd, TIMER_ANIM_ID, 16, None);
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
                if since.elapsed().as_millis() >= AUTOHIDE_HIDE_DELAY_MS {
                    tooltip::hide();
                    self.hovered = None;
                    self.bar_hidden = true;
                    self.start_anim();
                }
            }
        }
    }

    fn step_anim(
        &mut self,
    ) -> Option<(HWND, i32, i32, windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS)>
    {
        let now = Instant::now();
        let dt = now.duration_since(self.last_anim_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_anim_tick = now;
        let mut keep_going = self.anim.step(dt, &self.layout, &self.apps, self.hovered);

        // Smooth asymmetric auto-hide vertical slide animation:
        // fast responsive reveal (~120ms), graceful unhurried glide down (~380ms).
        let target_hide = if self.cfg.auto_hide && self.bar_hidden {
            1.0_f32
        } else {
            0.0_f32
        };
        if !system_info::animations_enabled() {
            self.hide_progress = target_hide;
        } else if (target_hide - self.hide_progress).abs() > 0.003 {
            let rate = if target_hide > self.hide_progress {
                8.5_f32
            } else {
                22.0_f32
            };
            let speed = 1.0 - (-rate * dt).exp();
            self.hide_progress += (target_hide - self.hide_progress) * speed;
            keep_going = true;
        } else if (target_hide - self.hide_progress).abs() > 0.0 {
            self.hide_progress = target_hide;
        }

        let desired_y = self.base_y + (self.hide_progress * self.hide_travel_px() as f32).round() as i32;
        let move_cmd = if desired_y != self.win_y {
            self.win_y = desired_y;
            let flags = if self.fullscreen_hidden {
                SWP_NOSIZE | SWP_NOACTIVATE
            } else {
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW
            };
            Some((self.hwnd, self.win_x, self.win_y, flags))
        } else {
            None
        };

        self.request_paint();
        if !keep_going && self.anim_running {
            self.anim_running = false;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_ANIM_ID);
            }
        }
        move_cmd
    }

    fn handle_menu_action(&mut self, action: MenuAction) -> Option<DeferredMenuOp> {
        match action {
            MenuAction::None => return None,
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
            MenuAction::LaunchNewWindow(path) => {
                return Some(DeferredMenuOp::LaunchExe(path));
            }
            MenuAction::RunAsAdmin(path) => {
                return Some(DeferredMenuOp::RunAsAdmin(path));
            }
            MenuAction::OpenFileLocation(path) => {
                return Some(DeferredMenuOp::OpenFileLocation(path));
            }
            MenuAction::CloseApp(hwnds) => {
                return Some(DeferredMenuOp::CloseWindows(hwnds));
            }
            MenuAction::OpenTaskManager => {
                return Some(DeferredMenuOp::OpenTaskManager);
            }
            MenuAction::ShowDesktop => {
                return Some(DeferredMenuOp::ShowDesktop);
            }
            MenuAction::OpenSettings => {
                return Some(DeferredMenuOp::OpenSettings(self.cfg.clone(), self.dark));
            }
        }
        let _ = self.cfg.save();
        self.request_paint();
        None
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
            let _ = KillTimer(self.hwnd, TIMER_PEEK_ID);
            start_menu::hide();
            tray::hide();
            calendar::hide();
            quick_settings::hide();
            peek::cancel_immediate();
            snap::cleanup();
            preview::hide();
            tooltip::hide();
            menu::close_if_open();
            for hook in self.hooks.drain(..) {
                let _ = UnhookWinEvent(hook);
            }
            if let Some(kb) = self.kb_hook.take() {
                let _ = UnhookWindowsHookEx(kb);
            }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        // Shut down the "Shell_TrayWnd" proxy BEFORE restoring Explorer / workarea so
        // SPIF_SENDCHANGE broadcasts never deadlock querying our own blocked proxy window.
        tray::shutdown_tray_proxy();
        if taskbar_native::is_native_hidden() {
            restore_native_taskbar();
        }
        self.appbar.unregister();
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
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
    if event == EVENT_SYSTEM_MOVESIZESTART {
        snap::on_move_size_start(hwnd);
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        snap::on_move_size_end(hwnd);
        return;
    }
    // Zero-frame suppression: if Explorer tries to show Shell_TrayWnd, disable & hide immediately!
    if taskbar_native::is_native_tray_hwnd(hwnd) {
        taskbar_native::suppress_tray_hwnd_now(hwnd);
        return;
    }
    // Zero-frame suppression: dismiss native Windows Start Menu whenever TinyBar replaces the bar.
    if ((event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_CREATE)
        && taskbar_native::dismiss_native_start_menu_hwnd(hwnd))
        || (event == EVENT_SYSTEM_FOREGROUND && taskbar_native::dismiss_native_start_menu_if_open())
    {
        return;
    }
    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
    if main_raw != 0 && !REFRESH_PENDING.swap(true, Ordering::AcqRel) {
        let main_hwnd = HWND(main_raw as *mut std::ffi::c_void);
        if hwnd == main_hwnd
            || PostMessageW(main_hwnd, WM_REFRESH_WINDOWS, WPARAM(0), LPARAM(0)).is_err()
        {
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
                if vk == VK_ESCAPE.0 && menu::is_open() {
                    menu::close_if_open();
                    return LRESULT(1);
                }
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
                let shift_down = GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
                // Ctrl+Esc also triggers the native Windows Start Menu: hijack it to open TinyStart instead.
                if vk == VK_ESCAPE.0
                    && !alt_down
                    && !shift_down
                    && GetAsyncKeyState(VK_CONTROL.0 as i32) < 0
                    && !WIN_DOWN.load(Ordering::SeqCst)
                {
                    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
                    if main_raw != 0 {
                        let main_hwnd = HWND(main_raw as *mut std::ffi::c_void);
                        let _ = PostMessageW(main_hwnd, WM_TOGGLE_START, WPARAM(0), LPARAM(0));
                        return LRESULT(1);
                    }
                }
                if vk == VK_SPACE.0
                    && alt_down
                    && !shift_down
                    && HIJACK_ALT_SPACE.load(Ordering::Relaxed)
                    && !WIN_DOWN.load(Ordering::SeqCst)
                    && GetAsyncKeyState(VK_CONTROL.0 as i32) >= 0
                {
                    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
                    if main_raw != 0 {
                        let now_ms = windows::Win32::System::SystemInformation::GetTickCount64();
                        let prev_ms = LAST_SPACE_SWALLOW_MS.swap(now_ms, Ordering::SeqCst);
                        // Swallow OS key-repeat while Space stays held (with 1200ms self-heal if UAC ate keyup)
                        if SWALLOW_SPACE_UP.swap(true, Ordering::SeqCst)
                            && now_ms.saturating_sub(prev_ms) < 1200
                        {
                            return LRESULT(1);
                        }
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
                // Win+Space toggles TinyStart independently of the taskbar (even when hidden/fullscreen)
                if vk == VK_SPACE.0
                    && WIN_DOWN.load(Ordering::SeqCst)
                    && !alt_down
                    && !shift_down
                    && GetAsyncKeyState(VK_CONTROL.0 as i32) >= 0
                {
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    let main_raw = MAIN_HWND.load(Ordering::Relaxed);
                    if main_raw != 0 {
                        let now_ms = windows::Win32::System::SystemInformation::GetTickCount64();
                        let prev_ms = LAST_SPACE_SWALLOW_MS.swap(now_ms, Ordering::SeqCst);
                        // Swallow OS key-repeat while Space stays held (with 1200ms self-heal if UAC ate keyup)
                        if SWALLOW_SPACE_UP.swap(true, Ordering::SeqCst)
                            && now_ms.saturating_sub(prev_ms) < 1200
                        {
                            return LRESULT(1);
                        }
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
                        let _ = PostMessageW(main_hwnd, WM_TOGGLE_START, WPARAM(1), LPARAM(0));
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
            } else if (msg == WM_KEYUP || msg == WM_SYSKEYUP)
                && vk == VK_SPACE.0
                && SWALLOW_SPACE_UP.swap(false, Ordering::SeqCst)
            {
                return LRESULT(1);
            } else if (msg == WM_KEYUP || msg == WM_SYSKEYUP) && is_win {
                let was_down = WIN_DOWN.swap(false, Ordering::SeqCst);
                let combo = WIN_COMBO_USED.swap(false, Ordering::SeqCst);
                if was_down && !combo {
                    // Swallow the original Win KEYUP and inject [0xE8 DOWN, 0xE8 UP, Win UP]
                    // in strict order so Windows NEVER interprets it as a solo Win tap and
                    // NEVER triggers StartMenuExperienceHost, while keeping Win+E/D/L/Shift+S working.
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
                        INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(vk),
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
                    return LRESULT(1);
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
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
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
        // Pinned UWP apps store `shell:AppsFolder\<AUMID>` as exe_path; show their clean title instead of raw AUMID
        if app
            .exe_path
            .get(..17)
            .is_some_and(|p| p.eq_ignore_ascii_case("shell:appsfolder\\"))
        {
            return app.title.clone();
        }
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
        // Never steal foreground from open popups or active apps when clicking the bar
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE),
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
            menu::close_if_open();
            let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            peek::cancel_immediate();
            tooltip::hide();
            preview::hide();
            tray::hide();
            calendar::hide();
            quick_settings::hide();
            let standalone = wparam.0 == 1;
            let mut start_info: Option<StartToggleInfo> = None;
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        // The palette is an independent centered overlay: it does
                        // not need (or wake) the bar, hidden or not.
                        // When triggered via Win+Space (standalone), anchor to the cursor's monitor.
                        let (anchor_x, anchor_y) = if standalone {
                            let mut cur = POINT::default();
                            if GetCursorPos(&mut cur).is_ok() {
                                (cur.x, cur.y)
                            } else {
                                (st.win_x + st.win_w_px / 2, st.base_y)
                            }
                        } else {
                            let ax = if st.cfg.compact_width || st.cfg.mode == config::BarMode::Floating {
                                st.win_x + st.win_w_px / 2
                            } else {
                                st.win_x + (220.0 * st.scale()).round() as i32
                            };
                            (ax, st.base_y)
                        };
                        start_info = Some((
                            anchor_x,
                            anchor_y,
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
            let mut native_bar_op: Option<bool> = None; // Some(true)=hide, Some(false)=restore
            let mut do_full_refresh = false;
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if wparam.0 == 1 {
                            // Live in-memory opacity preview from Settings slider (zero disk I/O)
                            let op = (lparam.0 as u8).min(100);
                            if st.cfg.glass_opacity != op {
                                st.cfg.glass_opacity = op;
                                st.apply_theme_and_backdrop();
                            }
                        } else {
                            let prev_replace = st.cfg.replace_native_taskbar;
                            st.cfg = Config::load();
                            if st.cfg.replace_native_taskbar && !prev_replace {
                                native_bar_op = Some(true);
                            } else if !st.cfg.replace_native_taskbar && prev_replace {
                                native_bar_op = Some(false);
                            }
                            do_full_refresh = true;
                        }
                    }
                }
            });
            // Invariant 1: execute native taskbar hide/restore (SPIF_SENDCHANGE) outside STATE borrow
            match native_bar_op {
                Some(true) => hide_native_taskbar(),
                Some(false) => {
                    restore_native_taskbar();
                    tray::ensure_proxy_topmost();
                }
                None => {}
            }
            if do_full_refresh {
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.sync_autohide_timer();
                            st.apply_theme_and_backdrop();
                            st.refresh_all();
                        }
                    }
                });
            }
            flush_bar_win32();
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
            flush_bar_win32();
            tray::prewarm();
            return LRESULT(0);
        }
        WM_STATUS_CHANGED | WM_POWERBROADCAST => {
            dispatch_status_refresh(hwnd);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_STATUS_ID {
                dispatch_status_refresh(hwnd);
                SetTimer(hwnd, TIMER_STATUS_ID, system_info::ms_until_next_minute(), None);
            } else if wparam.0 == TIMER_ANIM_ID {
                let move_cmd = STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            return st.step_anim();
                        }
                    }
                    None
                });
                if let Some((h, x, y, flags)) = move_cmd {
                    let _ = SetWindowPos(h, HWND_TOPMOST, x, y, 0, 0, flags);
                    menu::raise_if_open();
                }
            } else if wparam.0 == TIMER_AUTOHIDE_ID {
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.poll_autohide();
                        }
                    }
                });
                flush_bar_win32();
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
                flush_bar_win32();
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
            } else if wparam.0 == TIMER_PEEK_ID {
                let _ = KillTimer(hwnd, TIMER_PEEK_ID);
                let peek_trigger: Option<RECT> = STATE.with(|cell| {
                    let Ok(b) = cell.try_borrow() else {
                        return None;
                    };
                    let st = b.as_ref()?;
                    if !st.cfg.desktop_peek
                        || st.suppress_peek_until_leave
                        || st.menu_open
                        || st.bar_hidden
                        || st.fullscreen_hidden
                        || st.dragging_app.is_some()
                        || st.hovered != Some(ElementKind::ShowDesktop)
                    {
                        return None;
                    }
                    let sc = st.scale();
                    st.layout
                        .items
                        .iter()
                        .find(|i| i.kind == ElementKind::ShowDesktop)
                        .map(|it| RECT {
                            left: st.win_x + (it.x * sc).round() as i32,
                            top: st.win_y,
                            right: st.win_x + st.win_w_px,
                            bottom: st.win_y + st.win_h_px,
                        })
                });
                if let Some(trigger_rc) = peek_trigger {
                    if !system_info::is_desktop_shown() {
                        tooltip::hide();
                        preview::hide();
                        peek::begin(hwnd, trigger_rc);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            tooltip::hide();
            preview::hide();
            peek::cancel_immediate();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut captured = false;
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let dx = px / sc;
                        let dy = py / sc;
                        let hit = hit_test(&st.layout, dx, dy);
                        st.pressed_kind = hit;
                        if let Some(ElementKind::App(idx)) = hit {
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
                        st.pressed_kind = None;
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
            let mut hover_cmd: Option<HoverUiCmd> = None;
            let mut hide_overlays_on_drag = false;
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
                                hide_overlays_on_drag = true;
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
                            if next != Some(ElementKind::ShowDesktop) {
                                st.suppress_peek_until_leave = false;
                            }
                            st.hovered = next;
                            hover_cmd = Some(st.hover_ui_cmd());
                            st.start_anim();
                            st.request_paint();
                        }
                    }
                }
            });
            if hide_overlays_on_drag {
                let _ = KillTimer(hwnd, TIMER_PEEK_ID);
                peek::cancel_immediate();
                tooltip::hide();
                preview::hide();
            }
            if let Some(cmd) = hover_cmd {
                apply_hover_ui_cmd(hwnd, cmd);
            }
            flush_bar_win32();
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            tooltip::hide_soon();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            peek::end();
            if !preview::is_cursor_inside() {
                preview::hide_soon();
            }
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        st.suppress_peek_until_leave = false;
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
            tooltip::hide();
            preview::hide();
            peek::cancel_immediate();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;

            // Read & clear drag/press state BEFORE ReleaseCapture(), because ReleaseCapture()
            // dispatches WM_CAPTURECHANGED synchronously and would wipe pressed_kind & dragging_app!
            let (was_dragging, had_capture) = STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let captured = st.pressed_app.is_some();
                        let dragged = st.dragging_app.is_some();
                        st.pressed_app = None;
                        st.dragging_app = None;
                        if dragged {
                            st.pressed_kind = None;
                            let _ = st.cfg.save();
                            return (true, captured);
                        }
                        return (false, captured);
                    }
                }
                (false, false)
            });
            if was_dragging {
                if had_capture {
                    let _ = ReleaseCapture();
                }
                start_menu::hide();
                tray::hide();
                quick_settings::hide();
                calendar::hide();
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
            let mut pinned_tray_to_activate: Option<(TrayEntry, Option<RECT>)> = None;
            let mut clicked_kind: Option<ElementKind> = None;

            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let pressed = st.pressed_kind.take();
                        let released = hit_test(&st.layout, px / sc, py / sc);
                        if pressed == released {
                            clicked_kind = released;
                        }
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
                            if let Some(entry) = st.pinned_tray.get(idx).cloned() {
                                let icon_rc = st
                                    .layout
                                    .items
                                    .iter()
                                    .find(|it| it.kind == ElementKind::PinnedTray(idx))
                                    .map(|it| RECT {
                                        left: st.win_x + (it.x * sc).round() as i32,
                                        top: st.win_y + (it.y * sc).round() as i32,
                                        right: st.win_x + ((it.x + it.width) * sc).round() as i32,
                                        bottom: st.win_y + ((it.y + it.height) * sc).round() as i32,
                                    });
                                pinned_tray_to_activate = Some((entry, icon_rc));
                            }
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
                }
            });
            if had_capture {
                let _ = ReleaseCapture();
            }

            match clicked_kind {
                Some(ElementKind::Start) => {
                    tray::hide();
                    quick_settings::hide();
                    calendar::hide();
                    if let Some((ax, bar_y, bar_h, mat, acc, op, dark, pinned, pos)) = start_info {
                        start_menu::toggle(ax, bar_y, bar_h, mat, acc, op, dark, &pinned, pos);
                    }
                }
                Some(ElementKind::App(_)) => {
                    start_menu::hide();
                    tray::hide();
                    quick_settings::hide();
                    calendar::hide();
                    if let Some(app) = app_to_activate {
                        activate_app_item(&app);
                    }
                }
                Some(ElementKind::SystemTray) => {
                    start_menu::hide();
                    quick_settings::hide();
                    calendar::hide();
                    if let Some((ax, bar_y, mat, acc, op, dark)) = tray_info {
                        toggle_system_tray(hwnd, WM_TRAY_ORDER_SAVED, ax, bar_y, mat, acc, op, dark);
                    }
                }
                Some(ElementKind::PinnedTray(_)) => {
                    start_menu::hide();
                    tray::hide();
                    quick_settings::hide();
                    calendar::hide();
                    if let Some((entry, icon_rc)) = pinned_tray_to_activate {
                        tray::activate_tray_entry_pub(hwnd, &entry, icon_rc);
                    }
                }
                Some(ElementKind::Volume)
                | Some(ElementKind::Network)
                | Some(ElementKind::Battery) => {
                    start_menu::hide();
                    tray::hide();
                    calendar::hide();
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
                    start_menu::hide();
                    tray::hide();
                    quick_settings::hide();
                    if let Some((ax, bar_y, bar_h, mat, acc, op, dark)) = cal_info {
                        calendar::toggle(ax, bar_y, bar_h, mat, acc, op, dark);
                    }
                }
                Some(ElementKind::ShowDesktop) => {
                    start_menu::hide();
                    tray::hide();
                    quick_settings::hide();
                    calendar::hide();
                    STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.suppress_peek_until_leave = true;
                            }
                        }
                    });
                    show_desktop();
                }
                _ => {
                    start_menu::hide();
                    tray::hide();
                    quick_settings::hide();
                    calendar::hide();
                }
            }
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            peek::cancel_immediate();
            start_menu::hide();
            tray::hide();
            quick_settings::hide();
            calendar::hide();
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut exe_to_launch: Option<String> = None;
            STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        let sc = st.scale();
                        if let Some(ElementKind::App(idx)) = hit_test(&st.layout, px / sc, py / sc) {
                        if let Some(app) = st.apps.get(idx) {
                            if !app.exe_path.is_empty() {
                                exe_to_launch = Some(app.exe_path.clone());
                            }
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
                cell.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|st| st.hovered == Some(ElementKind::Volume)))
                    .unwrap_or(false)
            });
            if over_vol {
                adjust_volume(step);
                let mut hover_cmd: Option<HoverUiCmd> = None;
                STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let _ = st.refresh_status_only();
                            hover_cmd = Some(st.hover_ui_cmd());
                        }
                    }
                });
                if let Some(cmd) = hover_cmd {
                    apply_hover_ui_cmd(hwnd, cmd);
                }
                flush_bar_win32();
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            tooltip::hide();
            preview::hide();
            peek::cancel_immediate();
            start_menu::hide();
            tray::hide();
            calendar::hide();
            quick_settings::hide();
            let _ = KillTimer(hwnd, TIMER_PREVIEW_ID);
            let _ = KillTimer(hwnd, TIMER_PEEK_ID);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;

            // Clone config & target app and release RefCell borrow BEFORE nested menu loop!
            let mut pinned_tray_menu_target: Option<(TrayEntry, Option<RECT>)> = None;
            let menu_ctx: Option<(Config, Option<AppItem>)> = STATE.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return None;
                };
                let st = borrow.as_mut()?;
                let sc = st.scale();
                let hit = hit_test(&st.layout, px / sc, py / sc);
                if let Some(ElementKind::PinnedTray(idx)) = hit {
                    if let Some(entry) = st.pinned_tray.get(idx).cloned() {
                        let icon_rc = st
                            .layout
                            .items
                            .iter()
                            .find(|it| it.kind == ElementKind::PinnedTray(idx))
                            .map(|it| RECT {
                                left: st.win_x + (it.x * sc).round() as i32,
                                top: st.win_y + (it.y * sc).round() as i32,
                                right: st.win_x + ((it.x + it.width) * sc).round() as i32,
                                bottom: st.win_y + ((it.y + it.height) * sc).round() as i32,
                            });
                        st.menu_open = true;
                        pinned_tray_menu_target = Some((entry, icon_rc));
                    }
                    return None;
                }
                let app_target = match hit {
                    Some(ElementKind::App(idx)) => st.apps.get(idx).cloned(),
                    _ => None,
                };
                st.menu_open = true;
                Some((st.cfg.clone(), app_target))
            });

            if let Some((entry, icon_rc)) = pinned_tray_menu_target {
                tray::open_pinned_tray_menu(hwnd, &entry, WM_TRAY_ORDER_SAVED, icon_rc);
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
                let desktop_shown = system_info::is_desktop_shown();
                let action =
                    show_context_menu(hwnd, &cfg_copy, app_target.as_ref(), desktop_shown);
                let deferred_op = STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.menu_open = false;
                            return st.handle_menu_action(action);
                        }
                    }
                    None
                });
                flush_bar_win32();
                if let Some(op) = deferred_op {
                    match op {
                        DeferredMenuOp::OpenSettings(cfg_snap, dark) => {
                            settings_ui::open(hwnd, WM_CONFIG_UPDATED, &cfg_snap, dark);
                        }
                        DeferredMenuOp::OpenTaskManager => {
                            system_info::open_task_manager();
                        }
                        DeferredMenuOp::LaunchExe(path) => {
                            launch_exe(&path);
                        }
                        DeferredMenuOp::RunAsAdmin(path) => {
                            launch_exe_admin(&path);
                        }
                        DeferredMenuOp::OpenFileLocation(path) => {
                            open_file_location(&path);
                        }
                        DeferredMenuOp::ShowDesktop => {
                            show_desktop();
                        }
                        DeferredMenuOp::CloseWindows(hwnds) => {
                            for h in hwnds {
                                close_window(h);
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as f32).max(96.0);
            STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.relayout_and_reposition_with_dpi(Some(new_dpi));
                        st.request_paint();
                    }
                }
            });
            flush_bar_win32();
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
                                st.base_y + 10,
                            );
                        }
                        st.apply_theme_and_backdrop();
                        st.relayout_and_reposition();
                        st.request_paint();
                    }
                }
            });
            flush_bar_win32();
            return LRESULT(0);
        }
        WM_CLOSE | WM_ENDSESSION => {
            if msg == WM_ENDSESSION && wparam.0 == 0 {
                return LRESULT(0);
            }
            let taken = STATE.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut b| b.take())
            });
            if let Some(mut st) = taken {
                st.cleanup();
            }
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

fn is_tinybar_exe_path(path: &str) -> bool {
    let lower = path.trim().to_ascii_lowercase();
    lower == "tinybar.exe" || lower.ends_with("\\tinybar.exe") || lower.ends_with("/tinybar.exe")
}

fn is_tinybar_window_class(class_name: &str) -> bool {
    class_name == "TinyBarWindowClass"
}

struct TinyBarEnumCtx {
    self_pid: u32,
    hwnds: Vec<HWND>,
    pids: Vec<u32>,
}

unsafe extern "system" fn enum_tinybar_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut TinyBarEnumCtx);
    let mut cls_buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut cls_buf);
    if len > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..(len as usize).min(cls_buf.len())]);
        if is_tinybar_window_class(&cls) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && pid != ctx.self_pid {
                ctx.hwnds.push(hwnd);
                if !ctx.pids.contains(&pid) {
                    ctx.pids.push(pid);
                }
            }
        }
    }
    BOOL(1)
}

fn collect_other_tinybar_pids(self_pid: u32, pids: &mut Vec<u32>) {
    let mut raw_pids = vec![0u32; 2048];
    let mut bytes_returned: u32 = 0;
    loop {
        let buf_bytes = (raw_pids.len() * size_of::<u32>()) as u32;
        if unsafe { EnumProcesses(raw_pids.as_mut_ptr(), buf_bytes, &mut bytes_returned).is_err() } {
            return;
        }
        if (bytes_returned as usize) < raw_pids.len() * size_of::<u32>()
            || raw_pids.len() >= 16384
        {
            break;
        }
        raw_pids.resize(raw_pids.len() * 2, 0);
    }
    let count = (bytes_returned as usize) / size_of::<u32>();
    for &pid in &raw_pids[..count] {
        if pid == 0 || pid == self_pid || pids.contains(&pid) {
            continue;
        }
        unsafe {
            let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                continue;
            };
            let mut buf = [0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
            .is_ok();
            let _ = CloseHandle(proc_h);
            if ok && size > 0 {
                let exe = String::from_utf16_lossy(&buf[..size as usize]);
                if is_tinybar_exe_path(&exe) {
                    pids.push(pid);
                }
            }
        }
    }
}

/// Gracefully shuts down any other running TinyBar instance (`WM_CLOSE`, waiting up to 2 s
/// before force-terminating if hung) so `--restore` can reliably restore the native taskbar.
fn shutdown_other_tinybar_instances() {
    unsafe {
        let self_pid = GetCurrentProcessId();
        let mut ctx = TinyBarEnumCtx {
            self_pid,
            hwnds: Vec::new(),
            pids: Vec::new(),
        };
        let _ = EnumWindows(
            Some(enum_tinybar_windows_proc),
            LPARAM(&mut ctx as *mut TinyBarEnumCtx as isize),
        );
        collect_other_tinybar_pids(self_pid, &mut ctx.pids);
        if ctx.hwnds.is_empty() && ctx.pids.is_empty() {
            return;
        }

        // Open process handles before posting WM_CLOSE to avoid PID reuse races while waiting.
        let mut handles: Vec<HANDLE> = Vec::with_capacity(ctx.pids.len());
        for pid in &ctx.pids {
            if let Ok(h) = OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                *pid,
            ) {
                handles.push(h);
            }
        }

        for hwnd in &ctx.hwnds {
            let _ = PostMessageW(*hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }

        if !handles.is_empty() {
            let wait_slice = &handles[..handles.len().min(64)];
            let _ = WaitForMultipleObjects(wait_slice, true, 2000);
            for &h in &handles {
                if WaitForSingleObject(h, 0) != WAIT_OBJECT_0 {
                    let _ = TerminateProcess(h, 1);
                    let _ = WaitForSingleObject(h, 500);
                }
                let _ = CloseHandle(h);
            }
        }
    }
}

fn main() {
    // CLI escape hatch: `tinybar.exe --restore` shuts down any running TinyBar first,
    // then immediately restores the native Windows taskbar.
    if std::env::args().any(|a| a == "--restore") {
        shutdown_other_tinybar_instances();
        restore_native_taskbar();
        return;
    }

    // Panic hook: NEVER leave the user without a taskbar
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tray::shutdown_tray_proxy();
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

        HIJACK_ALT_SPACE.store(cfg.hijack_alt_space, Ordering::Relaxed);
        MAIN_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        start_menu::set_config_notify(hwnd, WM_CONFIG_UPDATED);

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let dark = backdrop::is_dark_mode();
        backdrop::set_blur_level(cfg.blur_level);
        backdrop::set_blur_strength(cfg.blur_strength);
        backdrop::apply_backdrop(hwnd, cfg.material, cfg.mode, dark, cfg.glass_opacity);
        snap::sync_theme(cfg.accent, dark);

        if cfg.replace_native_taskbar {
            hide_native_taskbar();
        }

        let appbar = AppBarGuard::new(hwnd);
        let Ok(renderer) = Renderer::new(hwnd, init_w as u32, init_h as u32, dpi) else {
            restore_native_taskbar();
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
            return;
        };

        // Start the lightweight Shell_TrayWnd notification proxy so tray icons capture their
        // live callbacks and right-click opens each app's authentic native context menu.
        tray::init_tray_proxy(hwnd, WM_TRAY_ORDER_SAVED);

        let (init_pinned_tray, init_tray) = if cfg.modules.system_tray {
            tray::collect_pinned_and_unpinned_count(&cfg.pinned_tray, &cfg.tray_order)
        } else {
            (Vec::new(), 0)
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
            pressed_kind: None,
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
            anim: BarAnimState::default(),
            anim_running: false,
            last_anim_tick: Instant::now(),
            bar_hidden: false,
            fullscreen_hidden: false,
            hide_progress: 0.0,
            mouse_away_since: None,
            suppress_peek_until_leave: false,
            menu_open: false,
            cleaned_up: false,
            pending_win32: DeferredBarWin32::default(),
            hooks,
            kb_hook,
        };
        state.sync_autohide_timer();
        state.refresh_all();
        let init_win32 = state.take_deferred_win32();

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });
        init_win32.apply();
        tray::prewarm();

        system_info::set_status_notify(hwnd, WM_STATUS_CHANGED);
        // Align clock updates to the wall-clock minute rollover (~0% idle CPU)
        SetTimer(hwnd, TIMER_STATUS_ID, system_info::ms_until_next_minute(), None);

        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        tray::shutdown_tray_proxy();
        if taskbar_native::is_native_hidden() {
            restore_native_taskbar();
        }
        STATE.with(|c| {
            c.borrow_mut().take();
        });
        CoUninitialize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_app_display_name_utf8_boundary_safe() {
        // Byte index 17 lands inside multibyte 'ñ' in "C:\\Users\\Abcdefgñ\\miapp.exe" (len 16 before 'ñ')
        let item = AppItem {
            hwnd: None,
            all_hwnds: Vec::new(),
            title: "Mi App".to_string(),
            exe_path: "C:\\Users\\Abcdefgñ\\miapp.exe".to_string(),
            is_active: false,
            is_pinned: false,
            icon_key: String::new(),
        };
        assert_eq!(clean_app_display_name(&item), "Miapp");

        let uwp = AppItem {
            exe_path: "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_string(),
            title: "Calculadora".to_string(),
            ..item
        };
        assert_eq!(clean_app_display_name(&uwp), "Calculadora");
    }

    #[test]
    fn test_is_tinybar_exe_path_and_class() {
        assert!(is_tinybar_exe_path(r"C:\Users\Dany\.cargo\bin\tinybar.exe"));
        assert!(is_tinybar_exe_path(r"C:\Builds\TinyBar.EXE"));
        assert!(is_tinybar_exe_path("tinybar.exe"));
        assert!(!is_tinybar_exe_path(r"C:\Windows\explorer.exe"));
        assert!(!is_tinybar_exe_path(r"C:\Apps\nottinybar.exe"));

        assert!(is_tinybar_window_class("TinyBarWindowClass"));
        assert!(!is_tinybar_window_class("Shell_TrayWnd"));
    }
}
