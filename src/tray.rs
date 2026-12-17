use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Instant;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GetSystemMetrics,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, KillTimer, LoadCursorW, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    IDC_ARROW, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_RESTORE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode};
use crate::icons::extract_icon_from_path;
use crate::theme::palette;
use crate::tooltip;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TRAY_ANIM: usize = 11;
const TRAY_COLS: usize = 4;
const CELL_SZ: f32 = 34.0;
const PAD: f32 = 6.0;

#[derive(Clone)]
struct TrayEntry {
    name: String,
    exe_path: String,
    pid: u32,
}

struct TrayFlyoutState {
    hwnd: HWND,
    dpi: f32,
    material: BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
    _d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    tooltip_fmt: IDWriteTextFormat,
    badge_fmt: IDWriteTextFormat,
    entries: Vec<TrayEntry>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    hovered: Option<usize>,
    tracking_mouse: bool,
    win_x: i32,
    win_y: i32,
    dip_w: f32,
    dip_h: f32,
    anim_start: Instant,
    slide_px: i32,
}

thread_local! {
    static TRAY_STATE: RefCell<Option<TrayFlyoutState>> = const { RefCell::new(None) };
}

fn exe_path_for_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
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
            String::from_utf16_lossy(&buf[..size as usize])
        } else {
            String::new()
        }
    }
}

fn get_running_processes() -> HashMap<String, (u32, String)> {
    let mut map = HashMap::new();
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned: u32 = 0;
    loop {
        let buf_bytes = (pids.len() * size_of::<u32>()) as u32;
        let ok = unsafe { EnumProcesses(pids.as_mut_ptr(), buf_bytes, &mut bytes_returned).is_ok() };
        if !ok {
            return map;
        }
        if (bytes_returned as usize) < pids.len() * size_of::<u32>() || pids.len() >= 16384 {
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    let count = (bytes_returned as usize) / size_of::<u32>();
    for &pid in &pids[..count] {
        let exe = exe_path_for_pid(pid);
        if exe.is_empty() {
            continue;
        }
        let lower_full = exe.to_lowercase();
        map.entry(lower_full).or_insert((pid, exe.clone()));
        if let Some(fname) = Path::new(&exe).file_name().and_then(|s| s.to_str()) {
            map.entry(format!("name:{}", fname.to_lowercase()))
                .or_insert((pid, exe));
        }
    }
    map
}

fn resolve_known_folder_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let replacements = [
        ("{6D809377-6AF0-444B-8957-A3773F02200E}", "C:\\Program Files"),
        (
            "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}",
            "C:\\Program Files (x86)",
        ),
        (
            "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}",
            "C:\\Windows\\System32",
        ),
        ("{F38BF404-1D43-42F2-9305-67DE0B28FC23}", "C:\\Windows"),
    ];
    let upper = trimmed.to_uppercase();
    for (guid, target) in replacements {
        if upper.starts_with(guid) {
            return format!("{}{}", target, &trimmed[guid.len()..]);
        }
    }
    trimmed.to_string()
}

fn read_reg_string(hkey: HKEY, value_name: PCWSTR) -> String {
    unsafe {
        let mut size: u32 = 0;
        if RegQueryValueExW(hkey, value_name, None, None, None, Some(&mut size)).is_err()
            || size < 2
        {
            return String::new();
        }
        let mut buf = vec![0u16; (size as usize / 2) + 1];
        if RegQueryValueExW(
            hkey,
            value_name,
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        )
        .is_ok()
        {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len])
        } else {
            String::new()
        }
    }
}

fn clean_tooltip(raw: &str, exe_path: &str) -> String {
    let cleaned: String = raw
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|&c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{200E}' | '\u{200F}'))
        .collect();
    let trimmed = cleaned.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("App")
        .to_string()
}

/// Discovers currently running background tray applications by cross-referencing
/// Windows 11's `HKCU\Control Panel\NotifyIconSettings` with live running processes.
fn collect_tray_entries() -> Vec<TrayEntry> {
    let running = get_running_processes();
    let mut entries = Vec::new();
    let mut seen_exes = HashSet::new();

    unsafe {
        let mut root_key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\NotifyIconSettings"),
            0,
            KEY_READ,
            &mut root_key,
        )
        .is_err()
        {
            return entries;
        }

        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            if RegEnumKeyExW(
                root_key,
                index,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            index += 1;

            let mut sub_key = HKEY::default();
            if RegOpenKeyExW(
                root_key,
                PCWSTR(name_buf.as_ptr()),
                0,
                KEY_READ,
                &mut sub_key,
            )
            .is_err()
            {
                continue;
            }

            let raw_exe = read_reg_string(sub_key, w!("ExecutablePath"));
            let raw_tip = read_reg_string(sub_key, w!("InitialTooltip"));
            let _ = RegCloseKey(sub_key);

            if raw_exe.is_empty() {
                continue;
            }
            let resolved = resolve_known_folder_path(&raw_exe);
            let lower_resolved = resolved.to_lowercase();

            // Skip explorer.exe shell host itself
            if lower_resolved.ends_with("\\explorer.exe") || lower_resolved.ends_with("\\tinybar.exe")
            {
                continue;
            }

            // Match against currently running processes (exact path first, then filename)
            let matched = running.get(&lower_resolved).or_else(|| {
                Path::new(&resolved)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|f| running.get(&format!("name:{}", f.to_lowercase())))
            });

            if let Some((pid, live_exe)) = matched {
                let dedup_key = live_exe.to_lowercase();
                if seen_exes.insert(dedup_key) {
                    let name = clean_tooltip(&raw_tip, live_exe);
                    entries.push(TrayEntry {
                        name,
                        exe_path: live_exe.clone(),
                        pid: *pid,
                    });
                }
            }
        }

        let _ = RegCloseKey(root_key);
    }

    entries.sort_by_key(|a| a.name.to_lowercase());
    entries
}

struct FindPidCtx {
    target_pid: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn find_pid_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut FindPidCtx);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == ctx.target_pid && IsWindowVisible(hwnd).as_bool() {
        ctx.found = Some(hwnd);
        return BOOL(0);
    }
    BOOL(1)
}

fn activate_tray_entry(entry: &TrayEntry) {
    // 1. Try activating an existing window belonging to this process
    let mut ctx = FindPidCtx {
        target_pid: entry.pid,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(
            Some(find_pid_window_proc),
            LPARAM(&mut ctx as *mut FindPidCtx as isize),
        );
        if let Some(hwnd) = ctx.found {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
            return;
        }
    }

    // 2. Otherwise launch its executable (single-instance tray apps surface their UI)
    if !entry.exe_path.is_empty() {
        let wide: Vec<u16> = Path::new(&entry.exe_path)
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR::null(),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOW,
            );
        }
    }
}

impl TrayFlyoutState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn cell_rect(&self, idx: usize) -> D2D_RECT_F {
        let col = idx % TRAY_COLS;
        let row = idx / TRAY_COLS;
        let x = PAD + col as f32 * CELL_SZ;
        let y = PAD + row as f32 * CELL_SZ;
        D2D_RECT_F {
            left: x + 2.0,
            top: y + 2.0,
            right: x + CELL_SZ - 2.0,
            bottom: y + CELL_SZ - 2.0,
        }
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<usize> {
        for i in 0..self.entries.len() {
            let r = self.cell_rect(i);
            if dip_x >= r.left && dip_x <= r.right && dip_y >= r.top && dip_y <= r.bottom {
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

    fn paint(&mut self) {
        for entry in &self.entries {
            if !entry.exe_path.is_empty() && !self.bitmaps.contains_key(&entry.exe_path) {
                let bmp = extract_icon_from_path(&entry.exe_path)
                    .and_then(|rgba| rgba.to_d2d_bitmap(&self.rt));
                self.bitmaps.insert(entry.exe_path.clone(), bmp);
            }
        }

        let dark = self.dark;
        let w = self.dip_w;
        let h = self.dip_h;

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

            let fg = pal.fg;
            let muted = pal.muted;
            let hover_bg = pal.hover_bg;
            let badge_bg = pal.card_bg;
            let border_col = pal.border;

            let Ok(fg_brush) = self.rt.CreateSolidColorBrush(&fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(muted_brush) = self.rt.CreateSolidColorBrush(&muted, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(hover_brush) = self.rt.CreateSolidColorBrush(&hover_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(badge_brush) = self.rt.CreateSolidColorBrush(&badge_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            if let Ok(border_brush) = self.rt.CreateSolidColorBrush(&border_col, None) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 0.5,
                        top: 0.5,
                        right: w - 0.5,
                        bottom: h - 0.5,
                    },
                    radiusX: 8.0,
                    radiusY: 8.0,
                };
                self.rt.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
            }

            if self.entries.is_empty() {
                draw_text(
                    &self.rt,
                    &self.tooltip_fmt,
                    "Sin iconos en segundo plano",
                    D2D_RECT_F {
                        left: PAD,
                        top: PAD,
                        right: w - PAD,
                        bottom: h - PAD,
                    },
                    &muted_brush,
                );
                let _ = self.rt.EndDraw(None, None);
                return;
            }

            // Icon grid
            for (i, entry) in self.entries.iter().enumerate() {
                let r = self.cell_rect(i);
                let is_hov = self.hovered == Some(i);
                if is_hov {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hover_brush);
                }

                let icon_sz = if is_hov { 19.0_f32 } else { 18.0_f32 };
                let ix = r.left + ((r.right - r.left) - icon_sz) * 0.5;
                let iy = r.top + ((r.bottom - r.top) - icon_sz) * 0.5;

                if let Some(Some(bmp)) = self.bitmaps.get(&entry.exe_path) {
                    let dst = D2D_RECT_F {
                        left: ix,
                        top: iy,
                        right: ix + icon_sz,
                        bottom: iy + icon_sz,
                    };
                    self.rt.DrawBitmap(
                        bmp,
                        Some(&dst),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else {
                    // Clean modern initial badge fallback
                    let br = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: ix,
                            top: iy,
                            right: ix + icon_sz,
                            bottom: iy + icon_sz,
                        },
                        radiusX: 6.0,
                        radiusY: 6.0,
                    };
                    self.rt.FillRoundedRectangle(&br, &badge_brush);
                    let ch = entry
                        .name
                        .chars()
                        .next()
                        .unwrap_or('•')
                        .to_uppercase()
                        .to_string();
                    draw_text(&self.rt, &self.badge_fmt, &ch, r, &fg_brush);
                }
            }

            let _ = self.rt.EndDraw(None, None);
        }
    }

    fn update_hover_tooltip(&self) {
        if let Some(idx) = self.hovered {
            if let Some(entry) = self.entries.get(idx) {
                let r = self.cell_rect(idx);
                let sc = self.scale();
                let cx = self.win_x + (((r.left + r.right) * 0.5) * sc).round() as i32;
                tooltip::show(
                    &entry.name,
                    cx,
                    self.win_y,
                    self.material,
                    self.glass_opacity,
                    self.dark,
                );
                return;
            }
        }
        tooltip::hide();
    }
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

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            TRAY_STATE.with(|cell| {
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
                let _ = KillTimer(hwnd, TIMER_TRAY_ANIM);
                tooltip::hide();
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TRAY_ANIM {
                let mut anim_pos: Option<(i32, i32, bool)> = None;
                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let t = (st.anim_start.elapsed().as_secs_f32() / 0.125).clamp(0.0, 1.0);
                            let eased = 1.0 - (1.0 - t).powi(3);
                            let cur_y =
                                st.win_y + ((1.0 - eased) * st.slide_px as f32).round() as i32;
                            anim_pos = Some((st.win_x, cur_y, t >= 1.0));
                        }
                    }
                });
                if let Some((wx, cy, done)) = anim_pos {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        wx,
                        cy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    if done {
                        let _ = KillTimer(hwnd, TIMER_TRAY_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                tooltip::hide();
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else if vk == 0x0D {
                // Enter activates the highlighted tray app
                let mut chosen: Option<TrayEntry> = None;
                TRAY_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            if let Some(idx) = st.hovered {
                                chosen = st.entries.get(idx).cloned();
                            }
                        }
                    }
                });
                if let Some(entry) = chosen {
                    tooltip::hide();
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    activate_tray_entry(&entry);
                }
            } else if matches!(vk, 0x25..=0x28) {
                // Arrow key navigation (Left/Up/Right/Down)
                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.entries.is_empty() {
                                return;
                            }
                            let len = st.entries.len();
                            let cols = TRAY_COLS;
                            let cur = st.hovered.unwrap_or(0);
                            let next = match vk {
                                0x25 => cur.saturating_sub(1),
                                0x27 => (cur + 1).min(len - 1),
                                0x26 => cur.saturating_sub(cols),
                                _ => (cur + cols).min(len - 1),
                            };
                            if st.hovered != Some(next) {
                                st.hovered = Some(next);
                                st.update_hover_tooltip();
                                st.request_paint();
                            }
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            TRAY_STATE.with(|cell| {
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
                            st.update_hover_tooltip();
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            tooltip::hide();
            TRAY_STATE.with(|cell| {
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
            tooltip::hide();
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut clicked: Option<TrayEntry> = None;
            TRAY_STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        let sc = st.scale();
                        if let Some(idx) = st.hit_test(px / sc, py / sc) {
                            clicked = st.entries.get(idx).cloned();
                        }
                    }
                }
            });
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Some(entry) = clicked {
                activate_tray_entry(&entry);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_initialized(material: BackdropMaterial, glass_opacity: u8, dark: bool) {
    let already = TRAY_STATE.with(|c| c.borrow().is_some());
    if already {
        return;
    }

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyTrayFlyoutClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tray_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name,
            w!("TinyTray"),
            WS_POPUP,
            0,
            0,
            180,
            100,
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
                width: 180,
                height: 100,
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

        let Ok(tooltip_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5,
            w!(""),
        ) else {
            return;
        };
        let _ = tooltip_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = tooltip_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = tooltip_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        let Ok(badge_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            10.5,
            w!(""),
        ) else {
            return;
        };
        let _ = badge_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = badge_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        TRAY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(TrayFlyoutState {
                hwnd,
                dpi,
                material,
                glass_opacity,
                dark,
                _d2d: d2d,
                _dwrite: dwrite,
                rt,
                tooltip_fmt,
                badge_fmt,
                entries: Vec::new(),
                bitmaps: HashMap::new(),
                hovered: None,
                tracking_mouse: false,
                win_x: 0,
                win_y: 0,
                dip_w: 180.0,
                dip_h: 100.0,
                anim_start: Instant::now(),
                slide_px: 10,
            });
        });
    }
}

pub fn is_open() -> bool {
    TRAY_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                return unsafe { IsWindowVisible(st.hwnd).as_bool() };
            }
        }
        false
    })
}

pub fn sync_theme(material: BackdropMaterial, glass_opacity: u8, dark: bool) {
    TRAY_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.material = material;
                st.glass_opacity = glass_opacity;
                st.dark = dark;
                backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);
                st.request_paint();
            }
        }
    });
}

/// Returns the count of currently active background tray apps (used to auto-hide `^` when 0).
pub fn count_active_tray_apps() -> usize {
    collect_tray_entries().len()
}

/// Toggles the glass System Tray icon grid flyout with hover tooltips right above `^`.
pub fn toggle_system_tray(
    anchor_x: i32,
    bar_top_y: i32,
    material: BackdropMaterial,
    glass_opacity: u8,
    dark: bool,
) {
    ensure_initialized(material, glass_opacity, dark);

    let show_params: Option<(HWND, i32, i32, i32, i32)> = TRAY_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                let _ = ShowWindow(st.hwnd, SW_HIDE);
                return None;
            }

            st.entries = collect_tray_entries();
            // Prune stale bitmaps for apps that exited
            let active_paths: HashSet<&str> =
                st.entries.iter().map(|e| e.exe_path.as_str()).collect();
            st.bitmaps
                .retain(|k, _| active_paths.contains(k.as_str()));
            st.hovered = None;
            st.material = material;
            st.glass_opacity = glass_opacity;
            st.dark = dark;

            let count = st.entries.len();
            let cols = if count == 0 {
                1
            } else {
                count.min(TRAY_COLS)
            };
            let rows = if count == 0 {
                1
            } else {
                count.div_ceil(TRAY_COLS).min(5)
            };

            let dip_w = if count == 0 {
                210.0
            } else {
                cols as f32 * CELL_SZ + PAD * 2.0
            };
            let dip_h = if count == 0 {
                52.0
            } else {
                rows as f32 * CELL_SZ + PAD * 2.0
            };

            let dpi = (GetDpiForWindow(st.hwnd) as f32).max(96.0);
            let scale = dpi / 96.0;
            let px_w = (dip_w * scale).round() as i32;
            let px_h = (dip_h * scale).round() as i32;

            st.dpi = dpi;
            st.dip_w = dip_w;
            st.dip_h = dip_h;
            st.rt.SetDpi(dpi, dpi);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w as u32,
                height: px_h as u32,
            });

            backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let gap = (10.0 * scale).round() as i32;
            let slide_px = (10.0 * scale).round() as i32;
            let x = (anchor_x - px_w / 2).clamp(10, (screen_w - px_w - 10).max(10));
            let y = (bar_top_y - px_h - gap).clamp(10, (screen_h - px_h - 10).max(10));
            st.win_x = x;
            st.win_y = y;
            st.slide_px = slide_px;
            st.anim_start = Instant::now();

            Some((st.hwnd, x, y + slide_px, px_w, px_h))
        }
    });

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_TRAY_ANIM, 8, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_known_folder_and_tooltip() {
        let p = resolve_known_folder_path("{6D809377-6AF0-444B-8957-A3773F02200E}\\Argus\\argus.exe");
        assert_eq!(p, "C:\\Program Files\\Argus\\argus.exe");
        assert_eq!(clean_tooltip("\u{202A}Spotify\u{202C}\nPlaying", "C:\\Spotify.exe"), "Spotify");
        assert_eq!(clean_tooltip("", "C:\\Tools\\PowerToys.exe"), "PowerToys");
    }
}
