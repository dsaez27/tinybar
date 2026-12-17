use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_UP,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, SHGetKnownFolderItem,
    ShellExecuteW, KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, IsWindowVisible, KillTimer,
    LoadCursorW, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode, PinnedApp};
use crate::icons::extract_icon_from_path;
use crate::system_info::open_uri;
use crate::theme::palette;

const MENU_W: f32 = 432.0;
const MENU_H: f32 = 516.0;
const COLS: usize = 4;
const VISIBLE_ROWS: usize = 4;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_START_ANIM: usize = 10;

#[derive(Clone)]
struct StartEntry {
    name: String,
    name_lower: String,
    path: String,
    is_uwp: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FooterBtn {
    Settings,
    Lock,
    Sleep,
    Restart,
    Shutdown,
}

impl FooterBtn {
    fn glyph(self) -> &'static str {
        match self {
            Self::Settings => "\u{E713}",
            Self::Lock => "\u{E72E}",
            Self::Sleep => "\u{E708}",
            Self::Restart => "\u{E777}",
            Self::Shutdown => "\u{E7E8}",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Settings => "Configuración",
            Self::Lock => "Bloquear",
            Self::Sleep => "Suspender",
            Self::Restart => "Reiniciar",
            Self::Shutdown => "Apagar",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    AppTile(usize),
    Footer(FooterBtn),
}

struct StartMenuState {
    hwnd: HWND,
    dpi: f32,
    ui_scale: f32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    _d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    header_fmt: IDWriteTextFormat,
    search_fmt: IDWriteTextFormat,
    label_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    avatar_fmt: IDWriteTextFormat,
    all_apps: Vec<StartEntry>,
    filtered: Vec<usize>,
    query: String,
    calc_result: Option<String>,
    scroll_row: usize,
    selected_idx: usize,
    keyboard_nav: bool,
    pending_power: Option<FooterBtn>,
    hovered: Option<HitTarget>,
    tracking_mouse: bool,
    username: String,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    anim_start: Instant,
    anim_running: bool,
    target_x: i32,
    target_y: i32,
    slide_px: i32,
}

thread_local! {
    static START_STATE: RefCell<Option<StartMenuState>> = const { RefCell::new(None) };
}

fn scan_dir_recursive(dir: &Path, out: &mut Vec<StartEntry>, seen: &mut HashSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_dir_recursive(&path, out, seen);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        if ext != "lnk" && ext != "url" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let name = stem.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let lower = name.to_lowercase();
        if lower.contains("uninstall")
            || lower.contains("desinstalar")
            || lower.contains("readme")
            || lower.contains("license")
            || lower.contains("manual")
            || lower.starts_with("help")
            || lower.starts_with("ayuda")
        {
            continue;
        }
        if seen.insert(lower.clone()) {
            out.push(StartEntry {
                name,
                name_lower: lower,
                path: path.to_string_lossy().to_string(),
                is_uwp: false,
            });
        }
    }
}

/// Discovers installed Microsoft Store / UWP apps from `shell:AppsFolder` (Settings, Calculator,
/// Terminal, Spotify, Photos, WhatsApp, etc.).
fn scan_uwp_apps(out: &mut Vec<StartEntry>, seen: &mut HashSet<String>) {
    unsafe {
        let Ok(folder): windows::core::Result<IShellItem> =
            SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
        else {
            return;
        };
        let Ok(enum_items): windows::core::Result<IEnumShellItems> =
            folder.BindToHandler(None, &BHID_EnumItems)
        else {
            return;
        };

        let mut items: [Option<IShellItem>; 1] = [None];
        let mut fetched = 0u32;
        while enum_items.Next(&mut items, Some(&mut fetched)).is_ok() && fetched == 1 {
            if let Some(item) = items[0].take() {
                let name = item
                    .GetDisplayName(SIGDN_NORMALDISPLAY)
                    .ok()
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
                        s
                    })
                    .unwrap_or_default()
                    .trim()
                    .to_string();

                let aumid = item
                    .GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                    .ok()
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
                        s
                    })
                    .unwrap_or_default()
                    .trim()
                    .to_string();

                if name.is_empty() || aumid.is_empty() {
                    continue;
                }
                let lower = name.to_lowercase();
                if lower.contains("uninstall") || lower.contains("desinstalar") {
                    continue;
                }
                if seen.insert(lower.clone()) {
                    out.push(StartEntry {
                        name,
                        name_lower: lower,
                        path: format!("shell:AppsFolder\\{}", aumid),
                        is_uwp: true,
                    });
                }
            }
        }
    }
}

/// Evaluates simple math expressions like `250 * 1.19`, `(1200 + 300) / 4`, `20% * 500`.
fn eval_math_expr(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.len() < 3 {
        return None;
    }
    // Must contain at least one digit and one operator
    let has_digit = trimmed.chars().any(|c| c.is_ascii_digit());
    let has_op = trimmed
        .chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '%'));
    if !has_digit || !has_op {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '(' | ')' | '.' | '%' | ' '))
    {
        return None;
    }

    let bytes: Vec<u8> = trimmed.bytes().filter(|&b| b != b' ').collect();
    let mut pos = 0usize;
    let val = parse_expr(&bytes, &mut pos)?;
    if pos != bytes.len() || !val.is_finite() {
        return None;
    }
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        Some(format!("{}", val.round() as i64))
    } else {
        let s = format!("{:.4}", val);
        Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
    }
}

fn parse_expr(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut left = parse_term(b, pos)?;
    while *pos < b.len() {
        match b[*pos] {
            b'+' => {
                *pos += 1;
                left += parse_term(b, pos)?;
            }
            b'-' => {
                *pos += 1;
                left -= parse_term(b, pos)?;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_term(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut left = parse_factor(b, pos)?;
    while *pos < b.len() {
        match b[*pos] {
            b'*' => {
                *pos += 1;
                left *= parse_factor(b, pos)?;
            }
            b'/' => {
                *pos += 1;
                let r = parse_factor(b, pos)?;
                if r.abs() < 1e-12 {
                    return None;
                }
                left /= r;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_factor(b: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos >= b.len() {
        return None;
    }
    if b[*pos] == b'-' {
        *pos += 1;
        return Some(-parse_factor(b, pos)?);
    }
    if b[*pos] == b'(' {
        *pos += 1;
        let val = parse_expr(b, pos)?;
        if *pos >= b.len() || b[*pos] != b')' {
            return None;
        }
        *pos += 1;
        return Some(val);
    }
    let start = *pos;
    while *pos < b.len() && (b[*pos].is_ascii_digit() || b[*pos] == b'.') {
        *pos += 1;
    }
    if *pos == start {
        return None;
    }
    let s = std::str::from_utf8(&b[start..*pos]).ok()?;
    let mut num: f64 = s.parse().ok()?;
    if *pos < b.len() && b[*pos] == b'%' {
        *pos += 1;
        num /= 100.0;
    }
    Some(num)
}

fn copy_to_clipboard(text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * size_of::<u16>();
    unsafe {
        // Allocate and populate HGLOBAL BEFORE touching the clipboard so a failure never wipes existing data
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            return;
        };
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
        let _ = GlobalUnlock(hmem);

        if OpenClipboard(HWND::default()).is_err() {
            let _ = GlobalFree(hmem);
            return;
        }
        let _ = EmptyClipboard();
        // CF_UNICODETEXT = 13; on success the OS owns hmem, on failure we must free it
        if SetClipboardData(13, HANDLE(hmem.0)).is_err() {
            let _ = GlobalFree(hmem);
        }
        let _ = CloseClipboard();
    }
}

fn match_quick_command(q: &str) -> Option<FooterBtn> {
    match q.trim().to_lowercase().as_str() {
        "apagar" | "shutdown" => Some(FooterBtn::Shutdown),
        "reiniciar" | "restart" | "reboot" => Some(FooterBtn::Restart),
        "suspender" | "sleep" => Some(FooterBtn::Sleep),
        "bloquear" | "lock" => Some(FooterBtn::Lock),
        "config" | "configuracion" | "configuración" | "settings" => Some(FooterBtn::Settings),
        _ => None,
    }
}

fn scan_start_apps(pinned: &[PinnedApp]) -> Vec<StartEntry> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    for p in pinned {
        if !p.exe_path.is_empty() {
            let name = if p.name.is_empty() {
                Path::new(&p.exe_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("App")
                    .to_string()
            } else {
                p.name.clone()
            };
            let lower = name.to_lowercase();
            if seen.insert(lower.clone()) {
                apps.push(StartEntry {
                    name,
                    name_lower: lower,
                    path: p.exe_path.clone(),
                    is_uwp: false,
                });
            }
        }
    }

    let mut discovered = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        let p = PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs");
        scan_dir_recursive(&p, &mut discovered, &mut seen);
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        let p = PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs");
        scan_dir_recursive(&p, &mut discovered, &mut seen);
    }
    scan_uwp_apps(&mut discovered, &mut seen);

    discovered.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    apps.extend(discovered);
    apps
}

fn launch_entry(entry: &StartEntry) {
    if entry.is_uwp {
        let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
        let arg: Vec<u16> = entry
            .path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR::null(),
                PCWSTR(exe.as_ptr()),
                PCWSTR(arg.as_ptr()),
                PCWSTR::null(),
                SW_SHOW,
            );
        }
    } else {
        let wide: Vec<u16> = Path::new(&entry.path)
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

fn run_power_action(btn: FooterBtn) {
    match btn {
        FooterBtn::Settings => open_uri("ms-settings:"),
        FooterBtn::Lock => {
            let _ = std::process::Command::new("rundll32.exe")
                .args(["user32.dll,LockWorkStation"])
                .spawn();
        }
        FooterBtn::Sleep => {
            let _ = std::process::Command::new("rundll32.exe")
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .spawn();
        }
        FooterBtn::Restart => {
            let _ = std::process::Command::new("shutdown")
                .args(["/r", "/t", "0"])
                .spawn();
        }
        FooterBtn::Shutdown => {
            let _ = std::process::Command::new("shutdown")
                .args(["/s", "/t", "0"])
                .spawn();
        }
    }
}

impl StartMenuState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0) * self.ui_scale
    }

    fn refilter(&mut self) {
        self.calc_result = eval_math_expr(&self.query);
        let q = self.query.trim().to_lowercase();
        self.filtered.clear();
        if q.is_empty() {
            self.filtered.extend(0..self.all_apps.len());
        } else {
            for (i, app) in self.all_apps.iter().enumerate() {
                if app.name_lower.starts_with(&q) {
                    self.filtered.push(i);
                }
            }
            for (i, app) in self.all_apps.iter().enumerate() {
                if !app.name_lower.starts_with(&q) && app.name_lower.contains(&q) {
                    self.filtered.push(i);
                }
            }
        }
        self.scroll_row = 0;
        self.selected_idx = 0;
    }

    fn max_scroll_row(&self) -> usize {
        let total_rows = self.filtered.len().div_ceil(COLS);
        total_rows.saturating_sub(VISIBLE_ROWS)
    }

    fn ensure_selected_visible(&mut self) {
        let row = self.selected_idx / COLS;
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + VISIBLE_ROWS {
            self.scroll_row = row + 1 - VISIBLE_ROWS;
        }
    }

    fn grid_rect(&self) -> (f32, f32, f32, f32) {
        let left = 18.0;
        let top = 92.0;
        let width = MENU_W - 36.0;
        let height = MENU_H - top - 60.0;
        (left, top, width, height)
    }

    fn tile_rect(&self, visible_slot: usize) -> D2D_RECT_F {
        let (gx, gy, gw, gh) = self.grid_rect();
        let col = visible_slot % COLS;
        let row = visible_slot / COLS;
        let cell_w = gw / COLS as f32;
        let cell_h = gh / VISIBLE_ROWS as f32;
        let pad = 4.0;
        D2D_RECT_F {
            left: gx + col as f32 * cell_w + pad,
            top: gy + row as f32 * cell_h + pad,
            right: gx + (col + 1) as f32 * cell_w - pad,
            bottom: gy + (row + 1) as f32 * cell_h - pad,
        }
    }

    fn footer_buttons(&self) -> [(FooterBtn, D2D_RECT_F); 5] {
        let btns = [
            FooterBtn::Settings,
            FooterBtn::Lock,
            FooterBtn::Sleep,
            FooterBtn::Restart,
            FooterBtn::Shutdown,
        ];
        let btn_w = 34.0_f32;
        let btn_h = 32.0_f32;
        let gap = 4.0_f32;
        let total_w = btns.len() as f32 * btn_w + (btns.len() - 1) as f32 * gap;
        let start_x = MENU_W - 18.0 - total_w;
        let y = MENU_H - 43.0;

        let mut out = [(FooterBtn::Settings, D2D_RECT_F::default()); 5];
        for (i, b) in btns.iter().enumerate() {
            let x = start_x + i as f32 * (btn_w + gap);
            out[i] = (
                *b,
                D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + btn_w,
                    bottom: y + btn_h,
                },
            );
        }
        out
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<HitTarget> {
        let start_idx = self.scroll_row * COLS;
        let visible_count = (COLS * VISIBLE_ROWS).min(self.filtered.len().saturating_sub(start_idx));
        for slot in 0..visible_count {
            let r = self.tile_rect(slot);
            if dip_x >= r.left && dip_x <= r.right && dip_y >= r.top && dip_y <= r.bottom {
                return Some(HitTarget::AppTile(start_idx + slot));
            }
        }
        for (btn, r) in self.footer_buttons() {
            if dip_x >= r.left && dip_x <= r.right && dip_y >= r.top && dip_y <= r.bottom {
                return Some(HitTarget::Footer(btn));
            }
        }
        None
    }

    fn launch_filtered_index(&self, filtered_pos: usize) {
        if let Some(&app_idx) = self.filtered.get(filtered_pos) {
            if let Some(app) = self.all_apps.get(app_idx) {
                let entry = app.clone();
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                launch_entry(&entry);
            }
        }
    }

    fn request_paint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn paint(&mut self) {
        let dark = self.dark;
        let w = MENU_W;
        let h = MENU_H;

        let start_idx = self.scroll_row * COLS;
        let visible_count = (COLS * VISIBLE_ROWS).min(self.filtered.len().saturating_sub(start_idx));
        for slot in 0..visible_count {
            let app_idx = self.filtered[start_idx + slot];
            let path = self.all_apps[app_idx].path.clone();
            if !self.bitmaps.contains_key(&path) {
                let bmp = extract_icon_from_path(&path).and_then(|rgba| rgba.to_d2d_bitmap(&self.rt));
                self.bitmaps.insert(path, bmp);
            }
        }

        let pal = palette(self.accent, dark, self.glass_opacity);
        unsafe {
            self.rt.BeginDraw();

            match self.material {
                BackdropMaterial::Solid => {
                    self.rt.Clear(Some(&pal.solid_bg));
                }
                _ => {
                    self.rt.Clear(Some(&pal.glass_tint));
                }
            }

            let fg = pal.fg;
            let muted = pal.muted;
            let surface = pal.card_bg;
            let footer_surface = pal.footer_bg;
            let hover_bg = pal.hover_bg;
            let accent = pal.accent;
            let border_col = pal.border;
            let danger_bg = pal.danger_hover;

            let Ok(fg_brush) = self.rt.CreateSolidColorBrush(&fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(muted_brush) = self.rt.CreateSolidColorBrush(&muted, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(surface_brush) = self.rt.CreateSolidColorBrush(&surface, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(footer_brush) = self.rt.CreateSolidColorBrush(&footer_surface, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(hover_brush) = self.rt.CreateSolidColorBrush(&hover_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(accent_brush) = self.rt.CreateSolidColorBrush(&accent, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(border_brush) = self.rt.CreateSolidColorBrush(&border_col, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(danger_brush) = self.rt.CreateSolidColorBrush(&danger_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            // 1. Search bar pill
            let search_rect = D2D_RECT_F {
                left: 18.0,
                top: 18.0,
                right: w - 18.0,
                bottom: 56.0,
            };
            let search_rr = D2D1_ROUNDED_RECT {
                rect: search_rect,
                radiusX: 19.0,
                radiusY: 19.0,
            };
            self.rt.FillRoundedRectangle(&search_rr, &surface_brush);
            self.rt.DrawRoundedRectangle(&search_rr, &border_brush, 1.0, None);

            // Search glyph
            draw_text(
                &self.rt,
                &self.icon_fmt,
                "\u{E721}",
                D2D_RECT_F {
                    left: 28.0,
                    top: 18.0,
                    right: 52.0,
                    bottom: 56.0,
                },
                &accent_brush,
                false,
            );

            let text_rect = D2D_RECT_F {
                left: 56.0,
                top: 18.0,
                right: w - 28.0,
                bottom: 56.0,
            };
            if self.query.is_empty() {
                draw_text(
                    &self.rt,
                    &self.search_fmt,
                    "Buscar aplicaciones...",
                    text_rect,
                    &muted_brush,
                    true,
                );
            } else {
                let shown = format!("{}|", self.query);
                draw_text(&self.rt, &self.search_fmt, &shown, text_rect, &fg_brush, true);
            }

            // Section header (or live calculator result / quick command banner)
            let header_label = if let Some(ref calc) = self.calc_result {
                format!("= {}   ·   Enter para copiar", calc)
            } else if let Some(cmd) = match_quick_command(&self.query) {
                format!("Comando: {}   ·   Enter para ejecutar", cmd.label())
            } else if self.query.is_empty() {
                "Aplicaciones".to_string()
            } else {
                format!("Resultados ({})", self.filtered.len())
            };
            let header_brush = if self.calc_result.is_some() || match_quick_command(&self.query).is_some() {
                &accent_brush
            } else {
                &muted_brush
            };
            draw_text(
                &self.rt,
                &self.header_fmt,
                &header_label,
                D2D_RECT_F {
                    left: 22.0,
                    top: 66.0,
                    right: w - 22.0,
                    bottom: 86.0,
                },
                header_brush,
                true,
            );

            // 2. App Grid
            if self.filtered.is_empty() {
                let (gx, gy, gw, gh) = self.grid_rect();
                draw_text(
                    &self.rt,
                    &self.search_fmt,
                    "Sin resultados",
                    D2D_RECT_F {
                        left: gx + 12.0,
                        top: gy,
                        right: gx + gw,
                        bottom: gy + gh,
                    },
                    &muted_brush,
                    false,
                );
            } else {
                for slot in 0..visible_count {
                    let filtered_pos = start_idx + slot;
                    let app_idx = self.filtered[filtered_pos];
                    let app = &self.all_apps[app_idx];
                    let r = self.tile_rect(slot);
                    let is_hovered = self.hovered == Some(HitTarget::AppTile(filtered_pos));
                    let is_selected = filtered_pos == self.selected_idx
                        && (self.keyboard_nav || !self.query.is_empty());

                    if is_hovered || is_selected {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: r,
                            radiusX: 10.0,
                            radiusY: 10.0,
                        };
                        self.rt.FillRoundedRectangle(&rr, &hover_brush);
                        if is_selected {
                            self.rt.DrawRoundedRectangle(&rr, &accent_brush, 1.0, None);
                        }
                    }

                    // High-res downsampled 30x30 icon (calm Fluent/macOS scale on hover)
                    let icon_sz = if is_hovered { 31.5_f32 } else { 30.0_f32 };
                    let ix = r.left + ((r.right - r.left) - icon_sz) * 0.5;
                    let iy = r.top + if is_hovered { 5.2 } else { 6.0 };
                    if let Some(Some(bmp)) = self.bitmaps.get(&app.path) {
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
                        let ch = app
                            .name
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .to_string();
                        draw_text(
                            &self.rt,
                            &self.avatar_fmt,
                            &ch,
                            D2D_RECT_F {
                                left: ix,
                                top: iy,
                                right: ix + icon_sz,
                                bottom: iy + icon_sz,
                            },
                            &accent_brush,
                            false,
                        );
                    }

                    // Crisp 2-line wrapped label with plenty of vertical room
                    let label_rect = D2D_RECT_F {
                        left: r.left + 3.0,
                        top: iy + icon_sz + 4.0,
                        right: r.right - 3.0,
                        bottom: r.bottom - 2.0,
                    };
                    draw_text(&self.rt, &self.label_fmt, &app.name, label_rect, &fg_brush, true);
                }

                // Scrollbar indicator
                let max_scroll = self.max_scroll_row();
                if max_scroll > 0 {
                    let (_, gy, _, gh) = self.grid_rect();
                    let thumb_h = (gh * (VISIBLE_ROWS as f32 / (max_scroll + VISIBLE_ROWS) as f32))
                        .clamp(28.0, gh);
                    let ratio = self.scroll_row as f32 / max_scroll as f32;
                    let ty = gy + ratio * (gh - thumb_h);
                    let sb_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: w - 8.0,
                            top: ty,
                            right: w - 4.5,
                            bottom: ty + thumb_h,
                        },
                        radiusX: 1.75,
                        radiusY: 1.75,
                    };
                    self.rt.FillRoundedRectangle(&sb_rr, &muted_brush);
                }
            }

            // 3. Polished Footer Bar
            let footer_y = h - 54.0;
            self.rt.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: footer_y,
                    right: w,
                    bottom: h,
                },
                &footer_brush,
            );
            self.rt.DrawLine(
                D2D_POINT_2F { x: 0.0, y: footer_y },
                D2D_POINT_2F { x: w, y: footer_y },
                &border_brush,
                1.0,
                None,
            );

            // Circular user avatar badge
            let av_cx = 32.0_f32;
            let av_cy = footer_y + 27.0;
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: av_cx, y: av_cy },
                    radiusX: 13.0,
                    radiusY: 13.0,
                },
                &surface_brush,
            );
            let initial = self
                .username
                .chars()
                .next()
                .unwrap_or('U')
                .to_uppercase()
                .to_string();
            draw_text(
                &self.rt,
                &self.avatar_fmt,
                &initial,
                D2D_RECT_F {
                    left: av_cx - 13.0,
                    top: av_cy - 13.0,
                    right: av_cx + 13.0,
                    bottom: av_cy + 13.0,
                },
                &accent_brush,
                false,
            );

            let footer_label = if let Some(pending) = self.pending_power {
                format!("¿Confirmar {}? (clic/Enter)", pending.label())
            } else {
                match self.hovered {
                    Some(HitTarget::Footer(b)) => b.label().to_string(),
                    _ => self.username.clone(),
                }
            };
            let footer_lbl_brush = if self.pending_power.is_some() {
                &accent_brush
            } else {
                &fg_brush
            };
            draw_text(
                &self.rt,
                &self.search_fmt,
                &footer_label,
                D2D_RECT_F {
                    left: 52.0,
                    top: footer_y + 2.0,
                    right: 225.0,
                    bottom: h - 2.0,
                },
                footer_lbl_brush,
                true,
            );

            for (btn, r) in self.footer_buttons() {
                let is_hov = self.hovered == Some(HitTarget::Footer(btn));
                let is_pending = self.pending_power == Some(btn);
                if is_hov || is_pending {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    let b = if btn == FooterBtn::Shutdown || is_pending {
                        &danger_brush
                    } else {
                        &hover_brush
                    };
                    self.rt.FillRoundedRectangle(&rr, b);
                }
                draw_text(&self.rt, &self.icon_fmt, btn.glyph(), r, &fg_brush, false);
            }

            let _ = self.rt.EndDraw(None, None);
        }
    }
}

unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    clip: bool,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let opts = if clip {
        D2D1_DRAW_TEXT_OPTIONS_CLIP
    } else {
        D2D1_DRAW_TEXT_OPTIONS_NONE
    };
    rt.DrawText(&wide, fmt, &rect, brush, opts, DWRITE_MEASURING_MODE_NATURAL);
}

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe extern "system" fn start_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            START_STATE.with(|cell| {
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
            let active = (wparam.0 & 0xFFFF) as u32;
            if active == WA_INACTIVE {
                let _ = KillTimer(hwnd, TIMER_START_ANIM);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_START_ANIM {
                START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let t =
                                (st.anim_start.elapsed().as_secs_f32() / 0.145).clamp(0.0, 1.0);
                            let eased = 1.0 - (1.0 - t).powi(3);
                            let cur_y = st.target_y
                                + ((1.0 - eased) * st.slide_px as f32).round() as i32;
                            let _ = SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                st.target_x,
                                cur_y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                            if t >= 1.0 {
                                st.anim_running = false;
                                let _ = KillTimer(hwnd, TIMER_START_ANIM);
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
            START_STATE.with(|cell| {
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
                            st.keyboard_nav = false;
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            START_STATE.with(|cell| {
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
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam.0);
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let max_r = st.max_scroll_row();
                        if delta < 0 && st.scroll_row < max_r {
                            st.scroll_row += 1;
                            st.request_paint();
                        } else if delta > 0 && st.scroll_row > 0 {
                            st.scroll_row -= 1;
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
            let mut footer_act: Option<FooterBtn> = None;
            let mut launch_pos: Option<usize> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        match st.hit_test(px / sc, py / sc) {
                            Some(HitTarget::AppTile(pos)) => {
                                st.pending_power = None;
                                launch_pos = Some(pos);
                            }
                            Some(HitTarget::Footer(btn)) => {
                                let needs_confirm =
                                    matches!(btn, FooterBtn::Shutdown | FooterBtn::Restart);
                                if needs_confirm && st.pending_power != Some(btn) {
                                    st.pending_power = Some(btn);
                                    st.request_paint();
                                } else {
                                    st.pending_power = None;
                                    footer_act = Some(btn);
                                }
                            }
                            None => {
                                if st.pending_power.is_some() {
                                    st.pending_power = None;
                                    st.request_paint();
                                }
                            }
                        }
                    }
                }
            });
            if let Some(pos) = launch_pos {
                START_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            st.launch_filtered_index(pos);
                        }
                    }
                });
            } else if let Some(btn) = footer_act {
                let _ = ShowWindow(hwnd, SW_HIDE);
                run_power_action(btn);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let mut exec_power: Option<FooterBtn> = None;
            let mut launch_pos: Option<usize> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if vk == VK_ESCAPE.0 {
                            if st.pending_power.is_some() {
                                st.pending_power = None;
                                st.request_paint();
                            } else if !st.query.is_empty() {
                                st.query.clear();
                                st.refilter();
                                st.request_paint();
                            } else {
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                        } else if vk == VK_RETURN.0 {
                            if let Some(pending) = st.pending_power.take() {
                                exec_power = Some(pending);
                            } else if let Some(ref res) = st.calc_result {
                                copy_to_clipboard(res);
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            } else if let Some(cmd) = match_quick_command(&st.query) {
                                if matches!(cmd, FooterBtn::Shutdown | FooterBtn::Restart) {
                                    st.pending_power = Some(cmd);
                                    st.request_paint();
                                } else {
                                    exec_power = Some(cmd);
                                }
                            } else if !st.filtered.is_empty() {
                                let idx = st.selected_idx.min(st.filtered.len() - 1);
                                launch_pos = Some(idx);
                            }
                        } else if vk == VK_BACK.0 {
                            st.pending_power = None;
                            if !st.query.is_empty() {
                                st.query.pop();
                                st.refilter();
                                st.request_paint();
                            }
                        } else if vk == VK_RIGHT.0 && st.selected_idx + 1 < st.filtered.len() {
                            st.selected_idx += 1;
                            st.keyboard_nav = true;
                            st.ensure_selected_visible();
                            st.request_paint();
                        } else if vk == VK_LEFT.0 && st.selected_idx > 0 {
                            st.selected_idx -= 1;
                            st.keyboard_nav = true;
                            st.ensure_selected_visible();
                            st.request_paint();
                        } else if vk == VK_DOWN.0 && st.selected_idx + COLS < st.filtered.len() {
                            st.selected_idx += COLS;
                            st.keyboard_nav = true;
                            st.ensure_selected_visible();
                            st.request_paint();
                        } else if vk == VK_UP.0 && st.selected_idx >= COLS {
                            st.selected_idx -= COLS;
                            st.keyboard_nav = true;
                            st.ensure_selected_visible();
                            st.request_paint();
                        }
                    }
                }
            });
            if let Some(btn) = exec_power {
                let _ = ShowWindow(hwnd, SW_HIDE);
                run_power_action(btn);
            } else if let Some(idx) = launch_pos {
                START_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            st.launch_filtered_index(idx);
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_CHAR => {
            let ch_u32 = wparam.0 as u32;
            if let Some(c) = char::from_u32(ch_u32) {
                if !c.is_control() {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                if st.query.len() < 40 {
                                    st.pending_power = None;
                                    st.query.push(c);
                                    st.refilter();
                                    st.request_paint();
                                }
                            }
                        }
                    });
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_initialized(
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    pinned: &[PinnedApp],
) {
    let already = START_STATE.with(|c| c.borrow().is_some());
    if already {
        return;
    }

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyStartMenuClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(start_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name,
            w!("TinyStart"),
            WS_POPUP,
            0,
            0,
            MENU_W as i32,
            MENU_H as i32,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let scale = dpi / 96.0;
        let px_w = (MENU_W * scale).round() as u32;
        let px_h = (MENU_H * scale).round() as u32;

        backdrop::apply_backdrop(hwnd, material, BarMode::Floating, dark);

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
        rt.SetDpi(dpi, dpi);
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        let Ok(header_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5,
            w!(""),
        ) else {
            return;
        };
        let _ = header_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = header_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let Ok(search_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            13.0,
            w!(""),
        ) else {
            return;
        };
        let _ = search_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = search_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = search_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        let Ok(label_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            10.5,
            w!(""),
        ) else {
            return;
        };
        let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        let _ = label_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);

        let Ok(icon_fmt) = dwrite.CreateTextFormat(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            15.0,
            w!(""),
        ) else {
            return;
        };
        let _ = icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = icon_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let Ok(avatar_fmt) = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            12.5,
            w!(""),
        ) else {
            return;
        };
        let _ = avatar_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = avatar_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let all_apps = scan_start_apps(pinned);
        let filtered: Vec<usize> = (0..all_apps.len()).collect();
        let username = std::env::var("USERNAME").unwrap_or_else(|_| "Usuario".to_string());

        START_STATE.with(|cell| {
            *cell.borrow_mut() = Some(StartMenuState {
                hwnd,
                dpi,
                ui_scale: 1.0,
                material,
                accent,
                glass_opacity,
                dark,
                _d2d: d2d,
                _dwrite: dwrite,
                rt,
                header_fmt,
                search_fmt,
                label_fmt,
                icon_fmt,
                avatar_fmt,
                all_apps,
                filtered,
                query: String::new(),
                calc_result: None,
                scroll_row: 0,
                selected_idx: 0,
                keyboard_nav: false,
                pending_power: None,
                hovered: None,
                tracking_mouse: false,
                username,
                bitmaps: HashMap::new(),
                anim_start: Instant::now(),
                anim_running: false,
                target_x: 0,
                target_y: 0,
                slide_px: 14,
            });
        });
    }
}

pub fn is_open() -> bool {
    START_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                return unsafe { IsWindowVisible(st.hwnd).as_bool() };
            }
        }
        false
    })
}

pub fn sync_theme(
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
) {
    START_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.material = material;
                st.accent = accent;
                st.glass_opacity = glass_opacity;
                st.dark = dark;
                backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark);
                st.request_paint();
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn toggle(
    anchor_center_x: i32,
    bar_top_y: i32,
    bar_height_dip: i32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    pinned: &[PinnedApp],
) {
    ensure_initialized(material, accent, glass_opacity, dark, pinned);

    let show_params: Option<(HWND, i32, i32, i32, i32)> = START_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                let _ = ShowWindow(st.hwnd, SW_HIDE);
                return None;
            }

            let dpi = (GetDpiForWindow(st.hwnd) as f32).max(96.0);
            let ui_scale = (bar_height_dip as f32 / 40.0).clamp(0.80, 1.12);
            let scale = (dpi / 96.0) * ui_scale;
            let px_w = (MENU_W * scale).round() as i32;
            let px_h = (MENU_H * scale).round() as i32;
            st.dpi = dpi;
            st.ui_scale = ui_scale;
            st.rt.SetDpi(dpi * ui_scale, dpi * ui_scale);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w as u32,
                height: px_h as u32,
            });

            st.material = material;
            st.accent = accent;
            st.glass_opacity = glass_opacity;
            st.dark = dark;
            backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark);

            st.query.clear();
            st.hovered = None;
            st.keyboard_nav = false;
            st.pending_power = None;
            st.refilter();

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let gap = (10.0 * scale).round() as i32;
            let slide_px = (14.0 * scale).round() as i32;
            let x = (anchor_center_x - px_w / 2).clamp(10, (screen_w - px_w - 10).max(10));
            let y = (bar_top_y - px_h - gap).clamp(10, (screen_h - px_h - 10).max(10));

            st.target_x = x;
            st.target_y = y;
            st.slide_px = slide_px;
            st.anim_start = Instant::now();
            st.anim_running = true;

            Some((st.hwnd, x, y + slide_px, px_w, px_h))
        }
    });

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_START_ANIM, 8, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_eval_math_expr() {
        assert_eq!(eval_math_expr("2 + 2").as_deref(), Some("4"));
        assert_eq!(eval_math_expr("250 * 1.19").as_deref(), Some("297.5"));
        assert_eq!(eval_math_expr("(1200 + 300) / 4").as_deref(), Some("375"));
        assert_eq!(eval_math_expr("20% * 500").as_deref(), Some("100"));
        assert_eq!(eval_math_expr("10 / 0"), None);
        assert_eq!(eval_math_expr("brave"), None);
        assert_eq!(eval_math_expr("42"), None);
    }
}
