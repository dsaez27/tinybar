use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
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
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RETURN, VK_RWIN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, GetWindowRect, IsWindow, IsWindowVisible, LoadCursorW, PostMessageW,
    RegisterClassExW, SetWindowPos, SetWindowsHookExW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, UnhookWindowsHookEx, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MSG,
    MSLLHOOKSTRUCT, SPI_GETACTIVEWINDOWTRACKING, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WA_INACTIVE, WH_MOUSE_LL,
    WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_NCACTIVATE, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN, WM_NULL,
    WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{BackdropMaterial, BarMode, Config};
use crate::taskbar_native;
use crate::theme::{apply_ellipsis_trimming, palette, rgba};
use crate::windows_track::AppItem;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_XBUTTONDOWN: u32 = 0x020B;
const MENU_W: f32 = 286.0;
const PAD: f32 = 8.0;
const ROW_H: f32 = 30.0;
const ROW_GAP: f32 = 2.0;
const SEP_H: f32 = 9.0;

static ACTIVE_MENU_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MenuAction {
    None,
    LaunchNewWindow(String),
    RunAsAdmin(String),
    OpenFileLocation(String),
    PinOrUnpinApp(String),
    CloseApp(Vec<HWND>),
    OpenTaskManager,
    ShowDesktop,
    OpenSettings,
}

#[derive(Clone)]
enum MenuEntry {
    Item {
        glyph: &'static str,
        label: String,
        action: MenuAction,
        danger: bool,
    },
    Separator,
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
    entries: Vec<MenuEntry>,
    dip_w: f32,
    dip_h: f32,
    zones: Vec<MenuZone>,
    hovered: Option<usize>, // index into zones
    pressed: Option<usize>, // index into zones
    tracking_mouse: bool,
    opening: bool,
    chosen: MenuAction,
    done: bool,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    row_fmt: IDWriteTextFormat,
    icon_fmt: Option<IDWriteTextFormat>,
    px_w: u32,
    px_h: u32,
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

fn build_menu_entries(app_target: Option<&AppItem>, desktop_shown: bool) -> Vec<MenuEntry> {
    let mut entries = Vec::with_capacity(10);

    if let Some(app) = app_target {
        let lower_exe = app.exe_path.to_lowercase();
        let is_uwp = lower_exe.starts_with("shell:appsfolder\\");
        let is_uwp_host = lower_exe.ends_with("\\applicationframehost.exe");
        let can_launch = !app.exe_path.is_empty() && !is_uwp_host;
        let is_desktop_exe = can_launch && !is_uwp;

        if can_launch {
            let launch_lbl = if app.all_hwnds.is_empty() {
                "Abrir".to_string()
            } else {
                "Abrir nueva ventana".to_string()
            };
            entries.push(MenuEntry::Item {
                glyph: "\u{E8A7}", // OpenInNewWindow
                label: launch_lbl,
                action: MenuAction::LaunchNewWindow(app.exe_path.clone()),
                danger: false,
            });
        }

        if is_desktop_exe {
            entries.push(MenuEntry::Item {
                glyph: "\u{E7EF}", // Admin shield
                label: "Ejecutar como administrador".to_string(),
                action: MenuAction::RunAsAdmin(app.exe_path.clone()),
                danger: false,
            });
            entries.push(MenuEntry::Item {
                glyph: "\u{E8B7}", // Folder
                label: "Abrir ubicación del archivo".to_string(),
                action: MenuAction::OpenFileLocation(app.exe_path.clone()),
                danger: false,
            });
        }

        if app.is_pinned || can_launch {
            entries.push(MenuEntry::Item {
                glyph: if app.is_pinned { "\u{E77A}" } else { "\u{E718}" },
                label: if app.is_pinned {
                    "Desfijar de la barra de tareas".to_string()
                } else {
                    "Fijar en la barra de tareas".to_string()
                },
                action: MenuAction::PinOrUnpinApp(app.icon_key.clone()),
                danger: false,
            });
        }

        if !app.all_hwnds.is_empty() {
            let close_lbl = if app.all_hwnds.len() > 1 {
                format!("Cerrar todas las ventanas ({})", app.all_hwnds.len())
            } else {
                "Cerrar ventana".to_string()
            };
            entries.push(MenuEntry::Item {
                glyph: "\u{E8BB}", // ChromeClose
                label: close_lbl,
                action: MenuAction::CloseApp(app.all_hwnds.clone()),
                danger: true,
            });
        }

        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }

        // Standard Windows 11 taskbar entries
        entries.push(MenuEntry::Item {
            glyph: "\u{E9D9}", // Task Manager
            label: "Administrador de tareas".to_string(),
            action: MenuAction::OpenTaskManager,
            danger: false,
        });
        entries.push(MenuEntry::Item {
            glyph: "\u{E713}", // Settings
            label: "Configuración de la barra de tareas".to_string(),
            action: MenuAction::OpenSettings,
            danger: false,
        });
    } else {
        // Empty taskbar right-click: Windows 11 native options + TinyBar essentials
        entries.push(MenuEntry::Item {
            glyph: "\u{E9D9}", // Task Manager
            label: "Administrador de tareas".to_string(),
            action: MenuAction::OpenTaskManager,
            danger: false,
        });
        entries.push(MenuEntry::Item {
            glyph: "\u{E7F4}", // Desktop / TVMonitor
            label: if desktop_shown {
                "Mostrar ventanas abiertas".to_string()
            } else {
                "Mostrar el escritorio".to_string()
            },
            action: MenuAction::ShowDesktop,
            danger: false,
        });
        entries.push(MenuEntry::Item {
            glyph: "\u{E713}", // Settings
            label: "Configuración de la barra de tareas".to_string(),
            action: MenuAction::OpenSettings,
            danger: false,
        });
    }

    entries
}

fn compute_menu_height(entries: &[MenuEntry]) -> f32 {
    let mut y = PAD;
    let mut prev_was_item = false;
    for entry in entries {
        match entry {
            MenuEntry::Item { .. } => {
                if prev_was_item {
                    y += ROW_GAP;
                }
                y += ROW_H;
                prev_was_item = true;
            }
            MenuEntry::Separator => {
                y += SEP_H;
                prev_was_item = false;
            }
        }
    }
    y + PAD
}

/// Computes the menu's top-left origin in physical pixels.
///
/// The menu is placed directly above `anchor_top` (the bar's top edge when the click lands on the
/// bar) so it never overlaps the taskbar. Near the top of the monitor it flips below the cursor,
/// clamped to the monitor's work margins.
fn compute_menu_origin(
    cursor: POINT,
    anchor_top: i32,
    px_w: i32,
    px_h: i32,
    sc: f32,
    mon: RECT,
) -> (i32, i32) {
    let margin = (10.0 * sc).round() as i32;
    let gap = (6.0 * sc).round() as i32;
    let min_x = mon.left + margin;
    let max_x = (mon.right - px_w - margin).max(min_x);
    let x = cursor.x.clamp(min_x, max_x);
    let min_y = mon.top + margin;
    let max_y = (mon.bottom - px_h - margin).max(min_y);
    let y = if anchor_top - px_h - gap >= min_y {
        anchor_top - px_h - gap
    } else {
        (cursor.y + gap).clamp(min_y, max_y)
    };
    (x, y)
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

    fn hit_test(&self, dx: f32, dy: f32) -> Option<usize> {
        for (i, z) in self.zones.iter().enumerate() {
            if dx >= z.rect.left && dx <= z.rect.right && dy >= z.rect.top && dy <= z.rect.bottom {
                return Some(i);
            }
        }
        None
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

    fn paint(&mut self) {
        self.zones.clear();
        let w = self.dip_w;
        let h = self.dip_h;
        let pal = palette(self.cfg.accent, self.dark, self.cfg.glass_opacity);

        unsafe {
            self.rt.BeginDraw();

            // Match taskbar backdrop & opacity 1:1
            if self.cfg.material == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(self.cfg.material) {
                self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
            }

            let (Ok(fg_b), Ok(muted_b), Ok(hover_b), Ok(border_b), Ok(danger_b)) = (
                self.rt.CreateSolidColorBrush(&pal.fg, None),
                self.rt.CreateSolidColorBrush(&pal.muted, None),
                self.rt.CreateSolidColorBrush(&pal.hover_bg, None),
                self.rt.CreateSolidColorBrush(&pal.border, None),
                self.rt.CreateSolidColorBrush(&pal.danger_hover, None),
            ) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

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

            let mut y = PAD;
            let mut prev_was_item = false;

            for entry in &self.entries {
                match entry {
                    MenuEntry::Item {
                        glyph,
                        label,
                        action,
                        danger,
                    } => {
                        if prev_was_item {
                            y += ROW_GAP;
                        }
                        let rr_box = D2D_RECT_F {
                            left: PAD,
                            top: y,
                            right: w - PAD,
                            bottom: y + ROW_H,
                        };
                        let zone_idx = self.zones.len();
                        self.zones.push(MenuZone {
                            rect: rr_box,
                            action: action.clone(),
                        });
                        if self.hovered == Some(zone_idx) {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: rr_box,
                                radiusX: 6.0,
                                radiusY: 6.0,
                            };
                            self.rt.FillRoundedRectangle(
                                &rr,
                                if *danger { &danger_b } else { &hover_b },
                            );
                        }
                        if let Some(ref ifmt) = self.icon_fmt {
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
                            label,
                            D2D_RECT_F {
                                left: rr_box.left + 30.0,
                                right: rr_box.right - 8.0,
                                ..rr_box
                            },
                            &fg_b,
                        );
                        y += ROW_H;
                        prev_was_item = true;
                    }
                    MenuEntry::Separator => {
                        let sep_y = y + SEP_H * 0.5;
                        self.rt.DrawLine(
                            D2D_POINT_2F {
                                x: PAD + 4.0,
                                y: sep_y,
                            },
                            D2D_POINT_2F {
                                x: w - PAD - 4.0,
                                y: sep_y,
                            },
                            &border_b,
                            1.0,
                            None,
                        );
                        y += SEP_H;
                        prev_was_item = false;
                    }
                }
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }
}

/// Returns true while the taskbar context menu is currently open.
pub fn is_open() -> bool {
    ACTIVE_MENU_HWND.load(Ordering::Relaxed) != 0
}

/// Re-asserts the open context menu at the top of the topmost band.
///
/// TinyBar re-applies `HWND_TOPMOST` whenever it repositions, animates or refreshes; those calls
/// can be dispatched through this menu's modal pump (timers, WinEvent-driven refreshes), which
/// would otherwise lift the bar above the menu. Callers invoke this right after raising the bar.
pub fn raise_if_open() {
    let raw = ACTIVE_MENU_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut c_void);
            if IsWindow(hwnd).as_bool() {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

/// Immediately dismisses the taskbar context menu if it is currently open.
pub fn close_if_open() {
    let raw = ACTIVE_MENU_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut c_void);
            if IsWindow(hwnd).as_bool() {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Temporary low-level mouse hook active ONLY while TinyMenu is visible.
/// Ensures clicking ANYWHERE outside the menu — including on `WS_EX_NOACTIVATE` TinyBar,
/// desktop, or elevated/Admin windows where `SetForegroundWindow` cannot take focus —
/// dismisses the menu immediately without blocking the click itself.
unsafe extern "system" fn menu_mouse_hook_proc(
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
            let raw = ACTIVE_MENU_HWND.load(Ordering::Relaxed);
            if raw != 0 && lparam.0 != 0 {
                let menu_hwnd = HWND(raw as *mut c_void);
                let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let mut rc = RECT::default();
                if GetWindowRect(menu_hwnd, &mut rc).is_ok() {
                    let pt = ms.pt;
                    if pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom {
                        let _ = PostMessageW(menu_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe fn finish_menu(hwnd: HWND) {
    MENU_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.done = true;
            }
        }
    });
    // Wake GetMessageW immediately when called from non-queued messages (e.g. WM_ACTIVATE)
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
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
                let is_opening = MENU_STATE.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|b| b.as_ref().map(|s| s.opening))
                        .unwrap_or(false)
                });
                if is_opening {
                    return LRESULT(0);
                }
                // Respect Windows ActiveWindowTracking (focus-follows-mouse): ignore hover-only
                // deactivation when neither a mouse button nor a switcher key is held; real outside
                // clicks are caught by `menu_mouse_hook_proc` (WH_MOUSE_LL).
                let mut tracking_on: i32 = 0;
                let hover_tracking = SystemParametersInfoW(
                    SPI_GETACTIVEWINDOWTRACKING,
                    0,
                    Some(&mut tracking_on as *mut i32 as *mut c_void),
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
                finish_menu(hwnd);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                finish_menu(hwnd);
                return LRESULT(0);
            } else if vk == VK_DOWN.0 || vk == VK_UP.0 || vk == VK_HOME.0 || vk == VK_END.0 {
                MENU_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.zones.is_empty() {
                                return;
                            }
                            let len = st.zones.len();
                            let next = match vk {
                                x if x == VK_HOME.0 => 0,
                                x if x == VK_END.0 => len - 1,
                                x if x == VK_DOWN.0 => {
                                    st.hovered.map(|i| (i + 1) % len).unwrap_or(0)
                                }
                                _ => st
                                    .hovered
                                    .map(|i| if i == 0 { len - 1 } else { i - 1 })
                                    .unwrap_or(len - 1),
                            };
                            if st.hovered != Some(next) {
                                st.hovered = Some(next);
                                st.request_paint();
                            }
                        }
                    }
                });
                return LRESULT(0);
            } else if vk == VK_RETURN.0 {
                let mut accepted = false;
                MENU_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if let Some(idx) = st.hovered {
                                if let Some(z) = st.zones.get(idx) {
                                    st.chosen = z.action.clone();
                                    st.done = true;
                                    accepted = true;
                                }
                            }
                        }
                    }
                });
                if accepted {
                    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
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
            let mut closed = false;
            MENU_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let released = st.hit_test(px / sc, py / sc);
                        let pressed = st.pressed.take();
                        if let Some(idx) = released {
                            if pressed == Some(idx) {
                                if let Some(z) = st.zones.get(idx) {
                                    st.chosen = z.action.clone();
                                    st.done = true;
                                    closed = true;
                                }
                            }
                        }
                    }
                }
            });
            if closed {
                let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            finish_menu(hwnd);
            return LRESULT(0);
        }
        WM_CLOSE | WM_DESTROY => {
            finish_menu(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn show_context_menu(
    owner_hwnd: HWND,
    cfg: &Config,
    app_target: Option<&AppItem>,
    desktop_shown: bool,
) -> MenuAction {
    // Prevent modal re-entrancy while another context menu pump is active
    if MENU_STATE.with(|cell| cell.try_borrow().map(|b| b.is_some()).unwrap_or(true)) {
        return MenuAction::None;
    }

    let entries = build_menu_entries(app_target, desktop_shown);
    let dip_w = MENU_W;
    let dip_h = compute_menu_height(&entries);

    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = taskbar_native::monitor_rect_at(pt.x, pt.y);
        let dpi = taskbar_native::monitor_dpi_at(pt.x, pt.y);
        let sc = dpi / 96.0;
        let px_w = (dip_w * sc).round() as i32;
        let px_h = (dip_h * sc).round() as i32;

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
            px_w.max(1),
            px_h.max(1),
            None,
            None,
            hinstance,
            None,
        ) else {
            return MenuAction::None;
        };

        let dark = backdrop::is_dark_mode();
        backdrop::apply_backdrop(hwnd, cfg.material, BarMode::Floating, dark, cfg.glass_opacity);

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

        let icon_fmt = dwrite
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
        if let Some(ref ifmt) = icon_fmt {
            let _ = ifmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = ifmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }

        MENU_STATE.with(|cell| {
            *cell.borrow_mut() = Some(GlassMenuState {
                hwnd,
                dpi,
                cfg: cfg.clone(),
                dark,
                entries,
                dip_w,
                dip_h,
                zones: Vec::new(),
                hovered: None,
                pressed: None,
                tracking_mouse: false,
                opening: true,
                chosen: MenuAction::None,
                done: false,
                d2d,
                _dwrite: dwrite,
                rt,
                row_fmt,
                icon_fmt,
                px_w: px_w.max(1) as u32,
                px_h: px_h.max(1) as u32,
            });
        });

        // Anchor the menu above the bar's top edge when the click landed on TinyBar, so no part
        // of the menu ever overlaps the taskbar; otherwise fall back to the cursor position.
        let mut anchor_top = pt.y;
        if !owner_hwnd.is_invalid() {
            let mut bar_rc = RECT::default();
            if IsWindowVisible(owner_hwnd).as_bool()
                && GetWindowRect(owner_hwnd, &mut bar_rc).is_ok()
                && pt.x >= bar_rc.left
                && pt.x <= bar_rc.right
                && pt.y >= bar_rc.top
                && pt.y <= bar_rc.bottom
            {
                anchor_top = bar_rc.top;
            }
        }
        let (x, y) = compute_menu_origin(pt, anchor_top, px_w, px_h, sc, mon);

        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
        let _ = ShowWindow(hwnd, SW_SHOW);
        taskbar_native::activate_popup(hwnd);
        MENU_STATE.with(|cell| {
            if let Ok(mut b) = cell.try_borrow_mut() {
                if let Some(st) = b.as_mut() {
                    st.opening = false;
                }
            }
        });
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);

        ACTIVE_MENU_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(menu_mouse_hook_proc), None, 0).ok();

        // Modal message pump until user clicks an option, presses Esc, or clicks outside
        let mut msg = MSG::default();
        loop {
            let already_done = MENU_STATE.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|s| s.done))
                    .unwrap_or(true)
            });
            if already_done || !IsWindow(hwnd).as_bool() {
                break;
            }
            let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if ret <= 0 {
                if ret == 0 {
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            // Extra guard: if a click hits another TinyBar window (WS_EX_NOACTIVATE), dismiss menu immediately
            if msg.hwnd != hwnd
                && matches!(
                    msg.message,
                    WM_LBUTTONDOWN
                        | WM_RBUTTONDOWN
                        | WM_MBUTTONDOWN
                        | WM_NCLBUTTONDOWN
                        | WM_NCRBUTTONDOWN
                )
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                break;
            }
            let for_menu = msg.hwnd == hwnd;
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            // Messages dispatched to TinyBar (its timers, refresh, anim) may re-raise the bar as
            // topmost; immediately put the menu back above it so it never ends up behind the bar.
            if !for_menu {
                raise_if_open();
            }
        }

        ACTIVE_MENU_HWND.store(0, Ordering::SeqCst);
        if let Some(hook) = mouse_hook {
            let _ = UnhookWindowsHookEx(hook);
        }

        let chosen = MENU_STATE.with(|cell| {
            cell.borrow_mut()
                .take()
                .map(|s| s.chosen)
                .unwrap_or(MenuAction::None)
        });
        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_menu_origin_sits_clear_above_bar() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let bar_top = 1028;
        let cursor = POINT { x: 960, y: 1050 };
        let (x, y) = compute_menu_origin(cursor, bar_top, 286, 215, 1.0, mon);
        assert_eq!(x, 960);
        // Bottom edge of the menu stays above the bar's top edge.
        assert_eq!(y + 215, bar_top - 6);
        assert!(y >= 10);
    }

    #[test]
    fn test_menu_origin_flips_below_cursor_near_monitor_top() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let cursor = POINT { x: 960, y: 60 };
        let (x, y) = compute_menu_origin(cursor, 40, 286, 215, 1.0, mon);
        assert_eq!(x, 960);
        assert_eq!(y, 66); // cursor.y + gap
    }

    #[test]
    fn test_menu_origin_clamps_to_monitor_margins() {
        let mon = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        // Near the right edge of the left monitor: menu must stay inside it.
        let cursor = POINT { x: -5, y: 1040 };
        let (x, y) = compute_menu_origin(cursor, 1028, 286, 215, 1.0, mon);
        assert_eq!(x, -10 - 286);
        assert_eq!(y, 1028 - 215 - 6);
    }

    #[test]
    fn test_taskbar_context_menu_has_windows_options() {
        let entries = build_menu_entries(None, false);
        let actions: Vec<&MenuAction> = entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Item { action, .. } => Some(action),
                MenuEntry::Separator => None,
            })
            .collect();
        assert!(actions.contains(&&MenuAction::OpenTaskManager));
        assert!(actions.contains(&&MenuAction::ShowDesktop));
        assert!(actions.contains(&&MenuAction::OpenSettings));
        // Config file and Quit live in Settings, not in the bar context menu.
        assert!(!entries.iter().any(|e| match e {
            MenuEntry::Item { label, .. } => {
                label.contains("config.toml") || label.contains("Salir")
            }
            MenuEntry::Separator => false,
        }));
        assert!(compute_menu_height(&entries) > 100.0);

        // Explorer-style dynamic label: switches to "Mostrar ventanas abiertas" when desktop is shown.
        let shown_entries = build_menu_entries(None, true);
        let show_desk_label = shown_entries.iter().find_map(|e| match e {
            MenuEntry::Item {
                label,
                action: MenuAction::ShowDesktop,
                ..
            } => Some(label.as_str()),
            _ => None,
        });
        assert_eq!(show_desk_label, Some("Mostrar ventanas abiertas"));
    }

    #[test]
    fn test_app_context_menu_has_windows_jump_actions() {
        let app = AppItem {
            hwnd: Some(HWND(std::ptr::dangling_mut::<c_void>())),
            all_hwnds: vec![
                HWND(std::ptr::dangling_mut::<c_void>()),
                HWND(std::ptr::without_provenance_mut::<c_void>(2)),
            ],
            title: "Brave".into(),
            exe_path: r"C:\Program Files\Brave\brave.exe".into(),
            is_active: true,
            is_pinned: false,
            icon_key: r"path:c:\program files\brave\brave.exe".into(),
        };
        let entries = build_menu_entries(Some(&app), false);
        let actions: Vec<&MenuAction> = entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Item { action, .. } => Some(action),
                MenuEntry::Separator => None,
            })
            .collect();
        assert!(actions
            .iter()
            .any(|a| matches!(a, MenuAction::LaunchNewWindow(_))));
        assert!(actions.iter().any(|a| matches!(a, MenuAction::RunAsAdmin(_))));
        assert!(actions
            .iter()
            .any(|a| matches!(a, MenuAction::OpenFileLocation(_))));
        assert!(actions
            .iter()
            .any(|a| matches!(a, MenuAction::PinOrUnpinApp(_))));
        assert!(actions.iter().any(|a| matches!(a, MenuAction::CloseApp(_))));
        assert!(actions.contains(&&MenuAction::OpenTaskManager));
        assert!(actions.contains(&&MenuAction::OpenSettings));
        assert!(!entries.iter().any(|e| match e {
            MenuEntry::Item { label, .. } => label.contains("Salir"),
            MenuEntry::Separator => false,
        }));
    }
}
