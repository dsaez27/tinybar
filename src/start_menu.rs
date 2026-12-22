use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::Instant;

use windows::core::{w, Interface, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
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
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SendInput, SetCapture, SetFocus, TrackMouseEvent, INPUT,
    INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LBUTTON, VK_LEFT, VK_LWIN,
    VK_MBUTTON, VK_MENU, VK_NEXT, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_RWIN, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellLinkW,
    SHGetKnownFolderItem, ShellExecuteW, ShellLink, KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow,
    SystemParametersInfoW, UnhookWindowsHookEx, CS_HREDRAW, CS_VREDRAW, HHOOK, HWND_TOPMOST,
    IDC_ARROW, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MSLLHOOKSTRUCT,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_XVIRTUALSCREEN,
    SPI_GETACTIVEWINDOWTRACKING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WA_INACTIVE,
    WH_MOUSE_LL, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::anim;
use crate::backdrop;
use crate::config::{
    AccentPreset, BackdropMaterial, BarMode, Config, PalettePosition, PaletteSectionsConfig,
    PinnedApp,
};
use crate::icons::extract_icon_from_path;
use crate::system_info::open_uri;
use crate::theme::palette;

// ---------------------------------------------------------------------------
// Layout (DIPs). Command Palette-style: wide surface, search on top, flat
// navigable list, contextual actions pane (Tab / right click), status footer.
// ---------------------------------------------------------------------------
const MENU_W: f32 = 760.0;
const MENU_H: f32 = 560.0;
const MIN_MENU_W: f32 = 540.0;
const MIN_MENU_H: f32 = 380.0;
const MIN_AUTO_MENU_H: f32 = SEARCH_TOP + SEARCH_H + crate::theme::SPACE_MD + FOOTER_H;
const RESIZE_BORDER_DIP: f32 = 5.0;
const RESIZE_CORNER_DIP: f32 = 16.0;
const DRAG_THRESHOLD_PX: i32 = 4;
// 2026/27 visual guide tokens (theme.rs): 20px page margin, 4px spacing grid,
// squircle icon tiles, grouped radii. Keep hit-tests in sync with paint().
const MARGIN: f32 = crate::theme::PAGE_MARGIN;
const SEARCH_TOP: f32 = MARGIN;
const SEARCH_H: f32 = 48.0;
const LIST_TOP: f32 = SEARCH_TOP + SEARCH_H + crate::theme::SPACE_LG;
const LIST_BOTTOM_INSET: f32 = crate::theme::SPACE_MD;
const FOOTER_H: f32 = 56.0;
const ROW_H: f32 = 56.0;
const HEADER_H: f32 = 28.0;
const TILE_SIZE: f32 = crate::theme::ICON_TILE;
const TILE_RADIUS: f32 = crate::theme::RADIUS_MD;
const ICON_SIZE: f32 = crate::theme::ICON_INNER;
const ACTION_PANEL_W: f32 = 280.0;
const ACTION_ROW_H: f32 = 40.0;
const ACTION_STEP: f32 = 44.0;
const MAX_SCAN_DEPTH: usize = 5;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_SYSCHAR: u32 = 0x0106;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_ICONS_READY: u32 = 0x8000 + 77;
const WM_APPS_READY: u32 = 0x8000 + 42;
const WM_FILES_READY: u32 = 0x8000 + 43;
const MA_ACTIVATE: isize = 1;
const TIMER_START_ANIM: usize = 10;
const PIN_BTN_SIZE: f32 = 28.0;

static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);
static NOTIFY_MSG: AtomicU32 = AtomicU32::new(0);

/// Registers the main taskbar HWND + message so pinning from TinyStart updates TinyBar live.
pub fn set_config_notify(main_hwnd: HWND, wm_config_updated: u32) {
    NOTIFY_HWND.store(main_hwnd.0 as isize, Ordering::SeqCst);
    NOTIFY_MSG.store(wm_config_updated, Ordering::SeqCst);
}

fn notify_config_updated() {
    let raw = NOTIFY_HWND.load(Ordering::SeqCst);
    let msg = NOTIFY_MSG.load(Ordering::SeqCst);
    if raw != 0 && msg != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(raw as *mut std::ffi::c_void),
                msg,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn pinned_list_equal(a: &[PinnedApp], b: &[PinnedApp]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.name == y.name && x.exe_path.to_lowercase() == y.exe_path.to_lowercase())
}

fn resolve_shortcut_exe(lnk_path: &str) -> Option<String> {
    if !lnk_path.to_lowercase().ends_with(".lnk") {
        return None;
    }
    let wide: Vec<u16> = Path::new(lnk_path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        // Pass flags = 0 (not SLGP_RAWPATH) so Windows expands %APPDATA% / %windir% / %USERPROFILE%
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len == 0 {
            return None;
        }
        let target = String::from_utf16_lossy(&buf[..len]);
        let target_path = Path::new(&target);
        if target.to_lowercase().ends_with(".exe") && target_path.exists() {
            Some(target)
        } else {
            None
        }
    }
}

fn resolve_pin_path(entry: &StartEntry) -> String {
    if entry.is_uwp {
        return entry.path.clone();
    }
    resolve_shortcut_exe(&entry.path).unwrap_or_else(|| entry.path.clone())
}

fn pin_button_rect(row_rect: D2D_RECT_F) -> D2D_RECT_F {
    let top = row_rect.top + (row_rect.bottom - row_rect.top - PIN_BTN_SIZE) * 0.5;
    let right = row_rect.right - 36.0;
    D2D_RECT_F {
        left: right - PIN_BTN_SIZE,
        top,
        right,
        bottom: top + PIN_BTN_SIZE,
    }
}

fn point_in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

/// Background-warmed icon pixel cache so `WM_PAINT` never blocks on COM / disk icon extraction.
fn bg_icon_cache() -> &'static std::sync::Mutex<HashMap<String, Option<crate::icons::IconRgba>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<String, Option<crate::icons::IconRgba>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

type PendingAppsSlot = std::sync::Mutex<Option<(Vec<StartEntry>, usize)>>;

static PENDING_APPS: PendingAppsSlot = std::sync::Mutex::new(None);
static PENDING_FILES: std::sync::Mutex<Option<Vec<FileEntry>>> = std::sync::Mutex::new(None);

fn spawn_apps_scan(hwnd: HWND, pinned: Vec<PinnedApp>) {
    let hwnd_raw = hwnd.0 as isize;
    std::thread::spawn(move || unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let result = scan_start_apps(&pinned);
        if let Ok(mut g) = PENDING_APPS.lock() {
            *g = Some(result);
        }
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            HWND(hwnd_raw as *mut std::ffi::c_void),
            WM_APPS_READY,
            WPARAM(0),
            LPARAM(0),
        );
        windows::Win32::System::Com::CoUninitialize();
    });
}

fn spawn_files_scan(hwnd: HWND) {
    let hwnd_raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let files = scan_user_files();
        if let Ok(mut g) = PENDING_FILES.lock() {
            *g = Some(files);
        }
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(hwnd_raw as *mut std::ffi::c_void),
                WM_FILES_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

fn spawn_icon_warmer(hwnd: HWND, paths: Vec<String>) {
    let hwnd_raw = hwnd.0 as isize;
    std::thread::spawn(move || unsafe {
        // Windows Shell icon APIs (SHGetFileInfoW / SHGetImageList / IShellItemImageFactory) require STA.
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let mut batch = 0usize;
        for path in paths {
            let already = bg_icon_cache()
                .lock()
                .map(|g| g.contains_key(&path))
                .unwrap_or(false);
            if already {
                continue;
            }
            let icon = extract_icon_from_path(&path);
            if let Ok(mut g) = bg_icon_cache().lock() {
                g.insert(path, icon);
            }
            batch += 1;
            if batch.is_multiple_of(8) {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    WM_ICONS_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            HWND(hwnd_raw as *mut std::ffi::c_void),
            WM_ICONS_READY,
            WPARAM(0),
            LPARAM(0),
        );
        windows::Win32::System::Com::CoUninitialize();
    });
}

#[derive(Clone)]
struct StartEntry {
    name: String,
    name_lower: String,
    keywords_lower: String,
    path: String,
    is_uwp: bool,
    is_pinned: bool,
}

#[derive(Clone)]
struct FileEntry {
    name: String,
    name_lower: String,
    path: String,
    parent_label: String,
    is_dir: bool,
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
            Self::Settings => "Configuración de TinyBar",
            Self::Lock => "Bloquear",
            Self::Sleep => "Suspender",
            Self::Restart => "Reiniciar",
            Self::Shutdown => "Apagar",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Settings => "Apariencia, transparencia, acento y paleta",
            Self::Lock => "Bloquear la sesión (Win+L)",
            Self::Sleep => "Suspender el equipo",
            Self::Restart => "Reiniciar el equipo",
            Self::Shutdown => "Apagar el equipo",
        }
    }

    fn destructive(self) -> bool {
        matches!(self, Self::Shutdown | Self::Restart)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AiProvider {
    ChatGpt,
    Copilot,
    Gemini,
    Claude,
}

impl AiProvider {
    fn all() -> [Self; 4] {
        [Self::ChatGpt, Self::Copilot, Self::Gemini, Self::Claude]
    }

    fn name(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT",
            Self::Copilot => "Copilot",
            Self::Gemini => "Gemini",
            Self::Claude => "Claude",
        }
    }

    /// Brand tile color (tuned so #FAFCFF text passes WCAG AA ~4.5:1+ contrast)
    fn color(self) -> D2D1_COLOR_F {
        match self {
            Self::ChatGpt => D2D1_COLOR_F {
                r: 0.043,
                g: 0.490,
                b: 0.376,
                a: 1.0,
            }, // #0B7D60 (WCAG ~5.1:1)
            Self::Copilot => D2D1_COLOR_F {
                r: 0.145,
                g: 0.392,
                b: 0.812,
                a: 1.0,
            }, // #2564CF (WCAG ~5.6:1)
            Self::Gemini => D2D1_COLOR_F {
                r: 0.176,
                g: 0.388,
                b: 0.851,
                a: 1.0,
            }, // #2D63D9 (WCAG ~5.4:1)
            Self::Claude => D2D1_COLOR_F {
                r: 0.690,
                g: 0.302,
                b: 0.176,
                a: 1.0,
            }, // #B04D2D (WCAG ~5.1:1)
        }
    }

    fn tile(self) -> &'static str {
        match self {
            Self::ChatGpt => "AI",
            Self::Copilot => "Co",
            Self::Gemini => "Ge",
            Self::Claude => "Cl",
        }
    }

    /// Opens the provider. ChatGPT/Copilot accept the prompt in the URL;
    /// Gemini/Claude do not, so the prompt is copied to the clipboard first.
    fn open(self, prompt: &str) {
        let enc = url_encode(prompt);
        match self {
            Self::ChatGpt => {
                let url = if prompt.trim().is_empty() {
                    "https://chatgpt.com/".to_string()
                } else {
                    format!("https://chatgpt.com/?q={enc}")
                };
                open_uri(&url);
            }
            Self::Copilot => {
                let url = if prompt.trim().is_empty() {
                    "https://copilot.microsoft.com/".to_string()
                } else {
                    format!("https://copilot.microsoft.com/?q={enc}")
                };
                open_uri(&url);
            }
            Self::Gemini => {
                if !prompt.trim().is_empty() {
                    copy_to_clipboard(prompt);
                }
                open_uri("https://gemini.google.com/app");
            }
            Self::Claude => {
                if !prompt.trim().is_empty() {
                    copy_to_clipboard(prompt);
                }
                open_uri("https://claude.ai/new");
            }
        }
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Clone, PartialEq)]
enum QuickActionKind {
    OpenUri(&'static str),
    ToggleMute,
    SetVolume(u8),
    ReloadApps,
    CenterPalette,
}

#[derive(Clone, PartialEq)]
enum ItemKind {
    App(usize),
    File(usize),
    Calc(String),
    Command(FooterBtn),
    Quick(QuickActionKind, &'static str),
    DirectUri(String),
    Ai(AiProvider),
    Web(String),
}

#[derive(Clone)]
struct PaletteItem {
    kind: ItemKind,
    title: String,
    subtitle: String,
}

enum Row {
    Header {
        title: String,
        collapsible: bool,
        collapsed: bool,
        count: usize,
    },
    Item(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    SectionHeader(usize),
    PaletteItem(usize),
    PinItem(usize),
    Action(usize),
    Footer(FooterBtn),
}

enum DeferredStartOp {
    None,
    LaunchApp(StartEntry, bool),
    OpenFolder(StartEntry),
    OpenFile(String),
    RevealFile(String),
    OpenUri(String),
    OpenAi(AiProvider, String),
    CopyText(String),
    PowerAction(FooterBtn),
    ToggleMute,
    SetVolume(u8),
    ResetGeometry(HWND, i32, i32, i32, i32),
}

fn execute_deferred_op(op: DeferredStartOp) {
    match op {
        DeferredStartOp::None => {}
        DeferredStartOp::LaunchApp(app, as_admin) => {
            if as_admin {
                launch_entry_admin(&app);
            } else {
                launch_entry(&app);
            }
        }
        DeferredStartOp::OpenFolder(app) => open_containing_folder(&app),
        DeferredStartOp::OpenFile(path) => open_file_path(&path),
        DeferredStartOp::RevealFile(path) => reveal_path_in_explorer(&path),
        DeferredStartOp::OpenUri(uri) => open_uri(&uri),
        DeferredStartOp::OpenAi(provider, prompt) => provider.open(&prompt),
        DeferredStartOp::CopyText(text) => copy_to_clipboard(&text),
        DeferredStartOp::PowerAction(btn) => run_power_action(btn),
        DeferredStartOp::ToggleMute => crate::system_info::toggle_volume_mute(),
        DeferredStartOp::SetVolume(pct) => crate::system_info::set_volume_percent(pct),
        DeferredStartOp::ResetGeometry(hwnd, x, y, w, h) => unsafe {
            let _ = KillTimer(hwnd, TIMER_START_ANIM);
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            let _ = InvalidateRect(hwnd, None, false);
        },
    }
}

static ACTIVE_START_HWND: AtomicIsize = AtomicIsize::new(0);
static START_MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);
const WM_XBUTTONDOWN: u32 = 0x020B;

/// Global low-level mouse hook active ONLY while the Command Palette is visible.
/// When Windows ActiveWindowTracking (hover-to-focus) is enabled, moving the cursor
/// outside the palette already deactivates it, so a subsequent click outside does not
/// fire another `WA_INACTIVE`. This hook posts `WM_CLOSE` on any click outside its rect.
unsafe extern "system" fn start_mouse_hook_proc(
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
            let raw = ACTIVE_START_HWND.load(Ordering::Relaxed);
            if raw != 0 && lparam.0 != 0 {
                let start_hwnd = HWND(raw as *mut std::ffi::c_void);
                let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let mut rc = RECT::default();
                if GetWindowRect(start_hwnd, &mut rc).is_ok() {
                    let pt = ms.pt;
                    if pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom {
                        let _ = PostMessageW(start_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe fn install_start_mouse_hook(hwnd: HWND) {
    ACTIVE_START_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    if START_MOUSE_HOOK.load(Ordering::Relaxed) == 0 {
        if let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(start_mouse_hook_proc), None, 0) {
            START_MOUSE_HOOK.store(hook.0 as isize, Ordering::SeqCst);
        }
    }
}

unsafe fn uninstall_start_mouse_hook() {
    ACTIVE_START_HWND.store(0, Ordering::SeqCst);
    let raw = START_MOUSE_HOOK.swap(0, Ordering::SeqCst);
    if raw != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(raw as *mut std::ffi::c_void));
    }
}

unsafe fn sync_auto_height_if_visible(hwnd: HWND) {
    let mut resize_op: Option<(i32, i32, i32, i32)> = None;
    START_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                if !IsWindowVisible(hwnd).as_bool() || st.resizing.is_some() || st.dragging {
                    return;
                }
                let sc = st.scale();
                let mon = crate::taskbar_native::monitor_rect_at(
                    st.target_x + st.px_w as i32 / 2,
                    st.target_y + st.px_h as i32 / 2,
                );
                let mh = (mon.bottom - mon.top).max(240);
                let max_dip_h = (mh as f32 / sc - 24.0).max(MIN_MENU_H);
                let target_dip_h = st.compute_auto_dip_h(max_dip_h);
                let new_px_h = (target_dip_h * sc).round().max(1.0) as u32;
                if !crate::system_info::animations_enabled()
                    || (target_dip_h - st.dip_h).abs() < 0.5
                {
                    st.target_dip_h = target_dip_h;
                    if new_px_h != st.px_h {
                        st.dip_h = target_dip_h;
                        st.px_h = new_px_h;
                        let _ = st.rt.Resize(&D2D_SIZE_U {
                            width: st.px_w,
                            height: st.px_h,
                        });
                        st.clamp_scroll();
                        st.request_paint();
                        resize_op =
                            Some((st.target_x, st.target_y, st.px_w as i32, st.px_h as i32));
                    }
                } else if (target_dip_h - st.target_dip_h).abs() >= 0.5 || new_px_h != st.px_h {
                    st.target_dip_h = target_dip_h;
                    st.start_anim();
                }
            }
        }
    });
    if let Some((x, y, w, h)) = resize_op {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

unsafe fn hide_start_window(hwnd: HWND, record_deactivate: bool) {
    uninstall_start_mouse_hook();
    let _ = KillTimer(hwnd, TIMER_START_ANIM);
    let mut had_capture = false;
    START_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                had_capture = st.dragging || st.resizing.is_some();
                st.programmatic_hide = true;
                st.finish_resize_or_drag();
                st.drag_armed = false;
                st.dragging = false;
                st.resizing = None;
                st.resize_moved = false;
                st.anim_running = false;
            }
        }
    });
    if had_capture {
        let _ = ReleaseCapture();
    }
    let _ = ShowWindow(hwnd, SW_HIDE);
    START_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.programmatic_hide = false;
                st.hovered = None;
                st.pressed = None;
                st.tracking_mouse = false;
                st.last_deactivated = if record_deactivate {
                    Some(Instant::now())
                } else {
                    None
                };
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeEdge {
    fn cursor_id(self) -> PCWSTR {
        match self {
            Self::Left | Self::Right => IDC_SIZEWE,
            Self::Top | Self::Bottom => IDC_SIZENS,
            Self::TopLeft | Self::BottomRight => IDC_SIZENWSE,
            Self::TopRight | Self::BottomLeft => IDC_SIZENESW,
        }
    }

    fn moves_left(self) -> bool {
        matches!(self, Self::Left | Self::TopLeft | Self::BottomLeft)
    }

    fn moves_right(self) -> bool {
        matches!(self, Self::Right | Self::TopRight | Self::BottomRight)
    }

    fn moves_top(self) -> bool {
        matches!(self, Self::Top | Self::TopLeft | Self::TopRight)
    }

    fn moves_bottom(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomLeft | Self::BottomRight)
    }
}

fn hit_test_resize_edge(dip_x: f32, dip_y: f32, dip_w: f32, dip_h: f32) -> Option<ResizeEdge> {
    if dip_x < 0.0 || dip_y < 0.0 || dip_x > dip_w || dip_y > dip_h {
        return None;
    }
    let on_left = dip_x <= RESIZE_BORDER_DIP;
    let on_right = dip_x >= dip_w - RESIZE_BORDER_DIP;
    let on_top = dip_y <= RESIZE_BORDER_DIP;
    let on_bottom = dip_y >= dip_h - RESIZE_BORDER_DIP;
    if !(on_left || on_right || on_top || on_bottom) {
        return None;
    }
    let near_left = dip_x <= RESIZE_CORNER_DIP;
    let near_right = dip_x >= dip_w - RESIZE_CORNER_DIP;
    let near_top = dip_y <= RESIZE_CORNER_DIP;
    let near_bottom = dip_y >= dip_h - RESIZE_CORNER_DIP;

    if (on_left || on_top) && near_left && near_top {
        Some(ResizeEdge::TopLeft)
    } else if (on_right || on_top) && near_right && near_top {
        Some(ResizeEdge::TopRight)
    } else if (on_left || on_bottom) && near_left && near_bottom {
        Some(ResizeEdge::BottomLeft)
    } else if (on_right || on_bottom) && near_right && near_bottom {
        Some(ResizeEdge::BottomRight)
    } else if on_left {
        Some(ResizeEdge::Left)
    } else if on_right {
        Some(ResizeEdge::Right)
    } else if on_top {
        Some(ResizeEdge::Top)
    } else {
        Some(ResizeEdge::Bottom)
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_resized_rect(
    edge: ResizeEdge,
    start_rect: (i32, i32, i32, i32),
    dx: i32,
    dy: i32,
    min_w: i32,
    min_h: i32,
    max_w: i32,
    max_h: i32,
) -> (i32, i32, i32, i32) {
    let (sx, sy, sw, sh) = start_rect;
    let right = sx + sw;
    let bottom = sy + sh;
    let max_w = max_w.max(min_w);
    let max_h = max_h.max(min_h);

    let (nx, nw) = if edge.moves_left() {
        let w = (sw - dx).clamp(min_w, max_w);
        (right - w, w)
    } else if edge.moves_right() {
        let w = (sw + dx).clamp(min_w, max_w);
        (sx, w)
    } else {
        (sx, sw)
    };

    let (ny, nh) = if edge.moves_top() {
        let h = (sh - dy).clamp(min_h, max_h);
        (bottom - h, h)
    } else if edge.moves_bottom() {
        let h = (sh + dy).clamp(min_h, max_h);
        (sy, h)
    } else {
        (sy, sh)
    };

    (nx, ny, nw, nh)
}

/// Clamps a resized rectangle `(nx, ny, nw, nh)` to `mon_bounds` `(left, top, right, bottom)`
/// without shifting the opposite anchor edge when pulling `Top` or `Left` hits the monitor edge.
fn clamp_resized_rect_to_monitor(
    edge: ResizeEdge,
    rect: (i32, i32, i32, i32),
    min_w: i32,
    min_h: i32,
    mon_bounds: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let (mut nx, mut ny, mut nw, mut nh) = rect;
    let (ml, mt, mr, mb) = mon_bounds;
    if edge.moves_left() && nx < ml {
        let right = nx + nw;
        nx = ml;
        nw = (right - ml).max(min_w);
    }
    if edge.moves_right() && nx + nw > mr {
        nw = (mr - nx).max(min_w);
    }
    if edge.moves_top() && ny < mt {
        let bottom = ny + nh;
        ny = mt;
        nh = (bottom - mt).max(min_h);
    }
    if edge.moves_bottom() && ny + nh > mb {
        nh = (mb - ny).max(min_h);
    }
    (nx, ny, nw, nh)
}

/// Clamps a dragged or restored TinyStart window origin `(x, y)` so `x` keeps at least
/// `min_keep_x_px` inside `virt_x_bounds` `(left, right)` and `y` never leaves `mon_bounds`
/// `(left, top, right, bottom)` off the top or bottom of the monitor.
fn clamp_drag_position(
    x: i32,
    y: i32,
    w_px: i32,
    h_px: i32,
    mon_bounds: (i32, i32, i32, i32),
    virt_x_bounds: (i32, i32),
    min_keep_x_px: i32,
) -> (i32, i32) {
    let (_ml, mt, _mr, mb) = mon_bounds;
    let (v_left, v_right) = virt_x_bounds;
    let keep_x = min_keep_x_px.clamp(1, w_px.max(1));
    let min_x = v_left - (w_px - keep_x);
    let max_x = (v_right - keep_x).max(min_x);
    let min_y = mt;
    let max_y = (mb - h_px).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

struct StartMenuState {
    hwnd: HWND,
    dpi: f32,
    ui_scale: f32,
    dip_w: f32,
    dip_h: f32,
    preferred_dip_h: f32,
    px_w: u32,
    px_h: u32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    header_fmt: IDWriteTextFormat,
    search_fmt: IDWriteTextFormat,
    title_fmt: IDWriteTextFormat,
    subtitle_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    avatar_fmt: IDWriteTextFormat,
    all_apps: Vec<StartEntry>,
    files: Vec<FileEntry>,
    pinned: Vec<PinnedApp>,
    pinned_count: usize,
    usage: HashMap<String, u32>,
    collapsed_sections: HashSet<String>,
    sections: PaletteSectionsConfig,
    items: Vec<PaletteItem>,
    rows: Vec<Row>,
    selected_idx: usize,
    query: String,
    query_all_selected: bool,
    scroll_row: usize,
    keyboard_nav: bool,
    status: Option<String>,
    hovered: Option<HitTarget>,
    pressed: Option<HitTarget>,
    tracking_mouse: bool,
    username: String,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    actions_open: bool,
    actions: Vec<String>,
    action_selected: usize,
    actions_anim_w: f32,
    sel_anim_y: Option<f32>,
    target_dip_h: f32,
    anim_start: Instant,
    last_anim_tick: Instant,
    anim_running: bool,
    target_x: i32,
    target_y: i32,
    slide_px: i32,
    palette_position: PalettePosition,
    custom_pos: Option<(i32, i32)>,
    drag_armed: bool,
    drag_start_x: i32,
    drag_start_y: i32,
    dragging: bool,
    drag_off_x: i32,
    drag_off_y: i32,
    resizing: Option<ResizeEdge>,
    hovered_resize: Option<ResizeEdge>,
    resize_moved: bool,
    resize_start_cur: (i32, i32),
    resize_start_rect: (i32, i32, i32, i32),
    opening: bool,
    programmatic_hide: bool,
    last_deactivated: Option<Instant>,
}

thread_local! {
    static START_STATE: RefCell<Option<StartMenuState>> = const { RefCell::new(None) };
}

/// Extracts folded searchable keywords (executable/target file stem, filename, and UWP AUMID
/// tokens) so queries like `"notepad"` match localized display names such as `"Bloc de notas"`.
fn extract_app_keywords(path: &str, resolved_exe: Option<&str>) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let push_tok = |tok: &str, out: &mut Vec<String>| {
        let folded = fold_diacritics(tok.trim());
        if !folded.is_empty() && !out.iter().any(|x| x == &folded) {
            out.push(folded);
        }
    };
    let push_path_tokens = |p: &str, out: &mut Vec<String>| {
        let path_obj = Path::new(p);
        if let Some(stem) = path_obj.file_stem().and_then(|s| s.to_str()) {
            push_tok(stem, out);
        }
        if let Some(fname) = path_obj.file_name().and_then(|s| s.to_str()) {
            push_tok(fname, out);
        }
    };

    let lower = path.to_lowercase();
    if let Some(rest) = lower.strip_prefix("shell:appsfolder\\") {
        let (pkg, app_id) = rest.split_once('!').unwrap_or((rest, ""));
        let pkg_clean = pkg.rsplit_once('_').map(|(head, _)| head).unwrap_or(pkg);
        for part in pkg_clean
            .split(['.', '_', '-'])
            .chain(app_id.split(['.', '_', '-']))
        {
            if !matches!(part, "" | "microsoft" | "app") {
                push_tok(part, &mut tokens);
            }
        }
    } else {
        if let Some(exe) = resolved_exe {
            push_path_tokens(exe, &mut tokens);
        }
        if !lower.ends_with(".lnk") && !lower.ends_with(".url") {
            push_path_tokens(path, &mut tokens);
        }
    }
    tokens.join(" ")
}

/// Ranks matching app indices for `q_folded` across display name, executable/target keywords,
/// multi-word queries, and word-initial acronyms.
fn match_apps(apps: &[StartEntry], q_folded: &str) -> Vec<usize> {
    let mut matched: Vec<usize> = Vec::new();
    let mut matched_set: HashSet<usize> = HashSet::new();
    if q_folded.is_empty() {
        return matched;
    }
    let q_len = q_folded.chars().count();
    for (i, app) in apps.iter().enumerate() {
        if app.name_lower.starts_with(q_folded) && matched_set.insert(i) {
            matched.push(i);
        }
    }
    for (i, app) in apps.iter().enumerate() {
        if app.name_lower.contains(q_folded) && matched_set.insert(i) {
            matched.push(i);
        }
    }
    if q_len >= 2 {
        for (i, app) in apps.iter().enumerate() {
            if app
                .keywords_lower
                .split_whitespace()
                .any(|kw| kw.starts_with(q_folded))
                && matched_set.insert(i)
            {
                matched.push(i);
            }
        }
        for (i, app) in apps.iter().enumerate() {
            if app.keywords_lower.contains(q_folded) && matched_set.insert(i) {
                matched.push(i);
            }
        }
    }
    let words: Vec<&str> = q_folded.split_whitespace().collect();
    if words.len() > 1 {
        for (i, app) in apps.iter().enumerate() {
            if words
                .iter()
                .all(|w| app.name_lower.contains(w) || app.keywords_lower.contains(w))
                && matched_set.insert(i)
            {
                matched.push(i);
            }
        }
    } else if q_len >= 2 {
        // Acronym / initials tier (e.g. "vsc" -> "Visual Studio Code", "wt" -> "Windows Terminal")
        for (i, app) in apps.iter().enumerate() {
            if word_initials(&app.name_lower).starts_with(q_folded) && matched_set.insert(i) {
                matched.push(i);
            }
        }
    }
    matched
}

fn query_select_all(query: &str, all_selected: &mut bool) -> bool {
    if !query.is_empty() && !*all_selected {
        *all_selected = true;
        true
    } else {
        false
    }
}

fn query_clear_all(query: &mut String, all_selected: &mut bool) -> bool {
    let changed = !query.is_empty() || *all_selected;
    query.clear();
    *all_selected = false;
    changed
}

fn query_push_char(query: &mut String, all_selected: &mut bool, c: char, max_chars: usize) -> bool {
    if *all_selected {
        query.clear();
        *all_selected = false;
    }
    if query.chars().count() < max_chars {
        query.push(c);
        true
    } else {
        false
    }
}

fn query_paste(query: &mut String, all_selected: &mut bool, clip: &str, max_chars: usize) -> bool {
    if clip.is_empty() {
        return false;
    }
    let was_selected = *all_selected;
    if *all_selected {
        query.clear();
        *all_selected = false;
    }
    let avail = max_chars.saturating_sub(query.chars().count());
    let before = query.len();
    query.extend(clip.chars().take(avail));
    was_selected || query.len() != before
}

fn query_backspace(query: &mut String, all_selected: &mut bool, ctrl_down: bool) -> bool {
    if query.is_empty() {
        *all_selected = false;
        return false;
    }
    if *all_selected {
        query.clear();
        *all_selected = false;
        return true;
    }
    if ctrl_down {
        while query.ends_with(char::is_whitespace) {
            query.pop();
        }
        while let Some(last) = query.chars().last() {
            if last.is_whitespace() {
                break;
            }
            query.pop();
        }
    } else {
        query.pop();
    }
    true
}

fn query_delete(query: &mut String, all_selected: &mut bool) -> bool {
    if *all_selected && !query.is_empty() {
        query.clear();
        *all_selected = false;
        true
    } else {
        false
    }
}

fn fold_diacritics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        out.push(match ch {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        });
    }
    out
}

fn should_skip_scan_dir(name_lower: &str) -> bool {
    name_lower.starts_with('.')
        || matches!(
            name_lower,
            "node_modules" | "target" | "appdata" | "__pycache__" | "$recycle.bin" | "venv"
        )
}

fn file_entry_glyph(is_dir: bool, name: &str) -> &'static str {
    if is_dir {
        return "\u{E8B7}"; // Folder
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" => "\u{EB9F}",
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "json" | "toml" | "yaml" | "yml" | "md"
        | "txt" | "html" | "css" | "c" | "cpp" | "h" | "ps1" | "bat" | "sh" => "\u{E943}",
        _ => "\u{E8A5}",
    }
}

fn scan_user_files() -> Vec<FileEntry> {
    const MAX_FILE_DEPTH: usize = 3;
    const MAX_FILES: usize = 4000;

    let Some(user_profile) = std::env::var_os("USERPROFILE") else {
        return Vec::new();
    };
    let home = std::path::PathBuf::from(user_profile);
    let candidates = [
        (home.join("Desktop"), "Escritorio"),
        (home.join("Documents"), "Documentos"),
        (home.join("Downloads"), "Descargas"),
        (home.join("Pictures"), "Imágenes"),
        (home.join("Music"), "Música"),
        (home.join("Videos"), "Vídeos"),
        (home.join("OneDrive").join("Desktop"), "Escritorio"),
        (home.join("OneDrive").join("Escritorio"), "Escritorio"),
        (home.join("OneDrive").join("Documents"), "Documentos"),
        (home.join("OneDrive").join("Documentos"), "Documentos"),
    ];

    let mut out = Vec::new();
    let mut visited_roots: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<(std::path::PathBuf, String, usize)> =
        std::collections::VecDeque::new();

    for (root, label) in candidates {
        if root.is_dir() {
            let key = root.to_string_lossy().to_lowercase();
            if visited_roots.insert(key) {
                queue.push_back((root, label.to_string(), 0));
            }
        }
    }

    while let Some((dir, root_label, depth)) = queue.pop_front() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let parent_hint = if depth == 0 {
            root_label.clone()
        } else {
            dir.file_name()
                .and_then(|s| s.to_str())
                .map(|sub| format!("{root_label} › {sub}"))
                .unwrap_or_else(|| root_label.clone())
        };

        for entry in rd.flatten() {
            if out.len() >= MAX_FILES {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let Some(name_os) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let name = name_os.trim().to_string();
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let name_lower = fold_diacritics(&name);
            let is_dir = ft.is_dir();

            if is_dir {
                if should_skip_scan_dir(&name_lower) {
                    continue;
                }
                if depth < MAX_FILE_DEPTH {
                    queue.push_back((path.clone(), root_label.clone(), depth + 1));
                }
            } else {
                if name_lower == "desktop.ini" || name_lower == "thumbs.db" {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if matches!(ext.as_str(), "lnk" | "url" | "tmp") {
                    continue;
                }
            }

            out.push(FileEntry {
                name,
                name_lower,
                path: path.to_string_lossy().to_string(),
                parent_label: parent_hint.clone(),
                is_dir,
            });
        }
    }

    out
}

/// Ranks matching user file/folder indices for `q_folded`, capped at `max_results`.
fn match_files(files: &[FileEntry], q_folded: &str, max_results: usize) -> Vec<usize> {
    let mut matched = Vec::new();
    let mut matched_set: HashSet<usize> = HashSet::new();
    if q_folded.chars().count() < 2 || max_results == 0 {
        return matched;
    }
    for (i, f) in files.iter().enumerate() {
        if f.name_lower.starts_with(q_folded) && matched_set.insert(i) {
            matched.push(i);
            if matched.len() >= max_results {
                return matched;
            }
        }
    }
    for (i, f) in files.iter().enumerate() {
        let word_hit = f
            .name_lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.starts_with(q_folded));
        if word_hit && matched_set.insert(i) {
            matched.push(i);
            if matched.len() >= max_results {
                return matched;
            }
        }
    }
    for (i, f) in files.iter().enumerate() {
        if f.name_lower.contains(q_folded) && matched_set.insert(i) {
            matched.push(i);
            if matched.len() >= max_results {
                return matched;
            }
        }
    }
    let words: Vec<&str> = q_folded.split_whitespace().collect();
    if words.len() > 1 {
        for (i, f) in files.iter().enumerate() {
            let parent_lower = fold_diacritics(&f.parent_label);
            if words
                .iter()
                .all(|w| f.name_lower.contains(w) || parent_lower.contains(w))
                && matched_set.insert(i)
            {
                matched.push(i);
                if matched.len() >= max_results {
                    return matched;
                }
            }
        }
    }
    matched
}

fn word_initials(norm: &str) -> String {
    norm.split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .collect()
}

fn scan_dir_recursive(
    dir: &Path,
    out: &mut Vec<StartEntry>,
    seen: &mut HashSet<String>,
    depth: usize,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Do not descend into symlinked directories (junction loops)
            let is_link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
            if !is_link {
                scan_dir_recursive(&path, out, seen, depth + 1);
            }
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
        let lower = fold_diacritics(&name);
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
            let path_str = path.to_string_lossy().to_string();
            let resolved_exe = if ext == "lnk" {
                resolve_shortcut_exe(&path_str)
            } else {
                None
            };
            let keywords_lower = extract_app_keywords(&path_str, resolved_exe.as_deref());
            out.push(StartEntry {
                name,
                name_lower: lower,
                keywords_lower,
                path: path_str,
                is_uwp: false,
                is_pinned: false,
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
                let lower = fold_diacritics(&name);
                if lower.contains("uninstall") || lower.contains("desinstalar") {
                    continue;
                }
                if seen.insert(lower.clone()) {
                    let full_path = format!("shell:AppsFolder\\{}", aumid);
                    let keywords_lower = extract_app_keywords(&full_path, None);
                    out.push(StartEntry {
                        name,
                        name_lower: lower,
                        keywords_lower,
                        path: full_path,
                        is_uwp: true,
                        is_pinned: false,
                    });
                }
            }
        }
    }
}

/// Evaluates simple math expressions like `250 * 1.19`, `(1200 + 300) / 4`, `20% * 500`.
/// Detects direct URLs, bare domains (`github.com`, `openai.com/chat`), `localhost:port`,
/// and `ms-settings:` URIs so Enter opens them directly instead of running a web search.
fn parse_direct_uri(input: &str) -> Option<String> {
    let t = input.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    let lower = t.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ms-settings:") {
        return Some(t.to_string());
    }
    if lower.starts_with("localhost:") || lower == "localhost" {
        return Some(format!("http://{t}"));
    }
    if let Some((host, _)) = t.split_once('/') {
        let h_lower = host.to_lowercase();
        if let Some((_, tld)) = h_lower.rsplit_once('.') {
            if (2..=6).contains(&tld.len())
                && tld.chars().all(|c| c.is_ascii_alphabetic())
                && !host.starts_with('.')
                && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                return Some(format!("https://{t}"));
            }
        }
    } else if let Some((_, tld)) = lower.rsplit_once('.') {
        // Never misclassify local executable/document filenames (e.g. notepad.exe, config.toml) as web URLs
        let is_file_ext = matches!(
            tld,
            "exe"
                | "dll"
                | "lnk"
                | "bat"
                | "cmd"
                | "ps1"
                | "msi"
                | "txt"
                | "pdf"
                | "png"
                | "jpg"
                | "jpeg"
                | "zip"
                | "rar"
                | "7z"
                | "rs"
                | "js"
                | "ts"
                | "py"
                | "toml"
                | "json"
                | "ini"
                | "log"
                | "cfg"
                | "md"
        );
        if !is_file_ext
            && (2..=6).contains(&tld.len())
            && tld.chars().all(|c| c.is_ascii_alphabetic())
            && !t.starts_with('.')
            && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Some(format!("https://{t}"));
        }
    }
    None
}

/// Instant Spotlight/PowerToys-style system actions, folders, volume control, and palette utilities.
fn match_quick_actions(input: &str) -> Vec<(QuickActionKind, &'static str, String, String)> {
    let q = fold_diacritics(input.trim());
    if q.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();

    // Dynamic volume command: `vol 50`, `volumen 35`, `volume 80`
    for prefix in ["volumen ", "volume ", "vol "] {
        if let Some(rest) = q.strip_prefix(prefix) {
            if let Ok(n) = rest.trim().trim_end_matches('%').parse::<u8>() {
                let pct = n.min(100);
                out.push((
                    QuickActionKind::SetVolume(pct),
                    "\u{E767}",
                    format!("Ajustar volumen a {pct}%"),
                    "Control inmediato de salida de audio".to_string(),
                ));
                return out;
            }
        }
    }

    let entries: &[(&[&str], QuickActionKind, &'static str, &str, &str)] = &[
        (&["silenciar", "silencio", "mute"], QuickActionKind::ToggleMute, "\u{E74F}", "Silenciar / activar audio", "Alterna el silencio del sistema"),
        (&["descargas", "downloads"], QuickActionKind::OpenUri("shell:Downloads"), "\u{E896}", "Carpeta Descargas", "Abrir carpeta de descargas en el Explorador"),
        (&["documentos", "documents"], QuickActionKind::OpenUri("shell:Personal"), "\u{E8A5}", "Carpeta Documentos", "Abrir Documentos en el Explorador"),
        (&["escritorio", "desktop"], QuickActionKind::OpenUri("shell:Desktop"), "\u{E7F4}", "Carpeta Escritorio", "Abrir Escritorio en el Explorador"),
        (&["imagenes", "fotos", "pictures"], QuickActionKind::OpenUri("shell:My Pictures"), "\u{EB9F}", "Carpeta Imágenes", "Abrir Imágenes en el Explorador"),
        (&["papelera", "recycle", "basura"], QuickActionKind::OpenUri("shell:RecycleBinFolder"), "\u{E74D}", "Papelera de reciclaje", "Abrir la papelera de Windows"),
        (&["wifi", "wi-fi", "red", "internet"], QuickActionKind::OpenUri("ms-settings:network-wifi"), "\u{E701}", "Configuración de Wi-Fi y red", "Abrir red en Configuración de Windows"),
        (&["bluetooth", "bt"], QuickActionKind::OpenUri("ms-settings:bluetooth"), "\u{E702}", "Configuración de Bluetooth", "Emparejar o gestionar dispositivos Bluetooth"),
        (&["pantalla", "brillo", "display", "monitor"], QuickActionKind::OpenUri("ms-settings:display"), "\u{E706}", "Brillo y pantalla", "Abrir configuración de pantalla y HDR"),
        (&["sonido", "audio", "sound"], QuickActionKind::OpenUri("ms-settings:sound"), "\u{E767}", "Configuración de sonido", "Elegir dispositivo de salida o entrada"),
        (&["bateria", "energia", "ahorro", "battery"], QuickActionKind::OpenUri("ms-settings:batterysaver"), "\u{E83F}", "Batería y ahorro de energía", "Abrir opciones de energía de Windows"),
        (&["luz nocturna", "night light", "nocturna"], QuickActionKind::OpenUri("ms-settings:nightlight"), "\u{E708}", "Luz nocturna", "Reducir luz azul de la pantalla"),
        (&["recargar", "refrescar", "reload", "actualizar apps"], QuickActionKind::ReloadApps, "\u{E72C}", "Recargar aplicaciones", "Re-escanear apps clásicas y de Microsoft Store"),
        (&["centrar", "centrar paleta", "resetear posicion"], QuickActionKind::CenterPalette, "\u{E740}", "Centrar TinyStart", "Restablecer la posición guardada de la paleta"),
    ];

    for (keywords, kind, glyph, title, sub) in entries {
        if keywords.iter().any(|k| k.starts_with(&q) || *k == q || (q.len() >= 3 && k.contains(&q))) {
            out.push((kind.clone(), *glyph, (*title).to_string(), (*sub).to_string()));
        }
    }
    out.truncate(4);
    out
}

/// Normalizes percentage sugar like `19% de 250`, `250 + 19%`, `250 - 19%` into standard arithmetic.
fn normalize_percent_sugar(input: &str) -> String {
    let lower = input.trim().to_lowercase();
    for sep in ["% de ", "% of "] {
        if let Some((pct_s, base_s)) = lower.split_once(sep) {
            if let (Ok(p), Ok(b)) = (pct_s.trim().parse::<f64>(), base_s.trim().parse::<f64>()) {
                return format!("({p} / 100) * {b}");
            }
        }
    }
    for op in ['+', '-'] {
        if let Some((left, right)) = lower.rsplit_once(op) {
            if let Some(pct_s) = right.trim().strip_suffix('%') {
                if let (Ok(base), Ok(p)) = (left.trim().parse::<f64>(), pct_s.trim().parse::<f64>()) {
                    return format!("{base} {op} ({base} * {p} / 100)");
                }
            }
        }
    }
    input.trim().to_string()
}

fn eval_math_expr(input: &str) -> Option<String> {
    let normalized = normalize_percent_sugar(input);
    let trimmed = normalized.trim();
    if trimmed.len() < 3 {
        return None;
    }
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
        if *pos < b.len() && b[*pos] != b')' {
            return None;
        }
        if *pos >= b.len() {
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

fn read_from_clipboard() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let mut result = None;
        // CF_UNICODETEXT = 13
        if let Ok(handle) = GetClipboardData(13) {
            let hmem = HGLOBAL(handle.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < 512 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text: String = String::from_utf16_lossy(slice)
                    .chars()
                    .map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c })
                    .filter(|c| !c.is_control())
                    .collect();
                let trimmed = text.trim().to_string();
                if !trimmed.is_empty() {
                    result = Some(trimmed);
                }
                let _ = GlobalUnlock(hmem);
            }
        }
        let _ = CloseClipboard();
        result
    }
}

fn match_quick_command(q: &str) -> Option<FooterBtn> {
    match fold_diacritics(q.trim()).as_str() {
        "apagar" | "shutdown" => Some(FooterBtn::Shutdown),
        "reiniciar" | "restart" | "reboot" => Some(FooterBtn::Restart),
        "suspender" | "sleep" => Some(FooterBtn::Sleep),
        "bloquear" | "lock" => Some(FooterBtn::Lock),
        "config" | "configuracion" | "settings" | "tema" | "apariencia" | "tinybar" | "paleta" => {
            Some(FooterBtn::Settings)
        }
        _ => None,
    }
}

/// Fast zero-I/O initial list built from pinned apps so TinyStart opens in < 10 ms.
fn pinned_seed_entries(pinned: &[PinnedApp]) -> (Vec<StartEntry>, usize) {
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
            let lower = fold_diacritics(&name);
            let path_lower = p.exe_path.to_lowercase();
            if seen.insert(lower.clone()) {
                let keywords_lower = extract_app_keywords(&p.exe_path, None);
                apps.push(StartEntry {
                    name,
                    name_lower: lower,
                    keywords_lower,
                    path: p.exe_path.clone(),
                    is_uwp: path_lower.starts_with("shell:appsfolder\\"),
                    is_pinned: true,
                });
            }
        }
    }
    let cnt = apps.len();
    (apps, cnt)
}

/// Returns (apps, pinned_count). Pinned apps always come first.
fn scan_start_apps(pinned: &[PinnedApp]) -> (Vec<StartEntry>, usize) {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    let mut seen_pinned_paths = HashSet::new();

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
            let lower = fold_diacritics(&name);
            let path_lower = p.exe_path.to_lowercase();
            if seen.insert(lower.clone()) && seen_pinned_paths.insert(path_lower.clone()) {
                let res_exe = resolve_shortcut_exe(&p.exe_path);
                if let Some(ref exe) = res_exe {
                    seen_pinned_paths.insert(exe.to_lowercase());
                }
                let keywords_lower = extract_app_keywords(&p.exe_path, res_exe.as_deref());
                apps.push(StartEntry {
                    name,
                    name_lower: lower,
                    keywords_lower,
                    path: p.exe_path.clone(),
                    is_uwp: path_lower.starts_with("shell:appsfolder\\"),
                    is_pinned: true,
                });
            }
        }
    }
    let pinned_count = apps.len();

    let mut discovered = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        let p = PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs");
        scan_dir_recursive(&p, &mut discovered, &mut seen, 0);
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        let p = PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs");
        scan_dir_recursive(&p, &mut discovered, &mut seen, 0);
    }
    scan_uwp_apps(&mut discovered, &mut seen);

    // Avoid duplicating apps already pinned from TinyBar (whose stem name may differ from the .lnk display name)
    if !seen_pinned_paths.is_empty() {
        discovered.retain(|d| {
            let dl = d.path.to_lowercase();
            if seen_pinned_paths.contains(&dl) {
                return false;
            }
            if !d.is_uwp {
                if let Some(exe) = resolve_shortcut_exe(&d.path) {
                    if seen_pinned_paths.contains(&exe.to_lowercase()) {
                        return false;
                    }
                }
            }
            true
        });
    }

    discovered.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    apps.extend(discovered);
    (apps, pinned_count)
}

fn usage_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("tinybar").join("palette_usage.txt");
    }
    PathBuf::from("palette_usage.txt")
}

const MAX_STATE_FILE_BYTES: u64 = 1024 * 1024;

fn read_bounded_text(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > max_bytes {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn load_usage() -> HashMap<String, u32> {
    let mut map = HashMap::new();
    if let Some(text) = read_bounded_text(&usage_path(), MAX_STATE_FILE_BYTES) {
        for line in text.lines() {
            if let Some((n, path)) = line.split_once('\t') {
                if let Ok(count) = n.parse::<u32>() {
                    map.insert(path.to_string(), count);
                }
            }
        }
    }
    map
}

fn palette_pos_path() -> PathBuf {
    usage_path().with_file_name("palette_pos.txt")
}

fn load_palette_pos() -> Option<(i32, i32)> {
    let text = read_bounded_text(&palette_pos_path(), MAX_STATE_FILE_BYTES)?;
    let (x, y) = text.trim().split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

fn save_palette_pos(pos: (i32, i32)) {
    let path = palette_pos_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("txt.tmp");
    let content = format!("{},{}", pos.0, pos.1);
    if fs::write(&tmp, &content).is_ok() && fs::rename(&tmp, &path).is_err() {
        let _ = fs::write(&path, &content);
        let _ = fs::remove_file(&tmp);
    }
}

fn palette_collapsed_path() -> PathBuf {
    usage_path().with_file_name("palette_collapsed.txt")
}

fn parse_collapsed_sections(text: &str) -> HashSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn serialize_collapsed_sections(sections: &HashSet<String>) -> String {
    let mut list: Vec<&str> = sections.iter().map(String::as_str).collect();
    list.sort_unstable();
    list.join("\n")
}

fn load_collapsed_sections() -> HashSet<String> {
    read_bounded_text(&palette_collapsed_path(), MAX_STATE_FILE_BYTES)
        .map(|text| parse_collapsed_sections(&text))
        .unwrap_or_default()
}

fn save_collapsed_sections(sections: &HashSet<String>) {
    let path = palette_collapsed_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("txt.tmp");
    let content = serialize_collapsed_sections(sections);
    if fs::write(&tmp, &content).is_ok() && fs::rename(&tmp, &path).is_err() {
        let _ = fs::write(&path, &content);
        let _ = fs::remove_file(&tmp);
    }
}

fn clear_palette_pos() {
    let _ = fs::remove_file(palette_pos_path());
}

fn palette_size_path() -> PathBuf {
    usage_path().with_file_name("palette_size.txt")
}

fn load_palette_size() -> Option<(f32, f32)> {
    let text = read_bounded_text(&palette_size_path(), MAX_STATE_FILE_BYTES)?;
    let (w_s, h_s) = text.trim().split_once(',')?;
    let w: f32 = w_s.trim().parse().ok()?;
    let h: f32 = h_s.trim().parse().ok()?;
    if w.is_finite() && h.is_finite() {
        Some((w.clamp(MIN_MENU_W, 2400.0), h.clamp(MIN_MENU_H, 1600.0)))
    } else {
        None
    }
}

fn save_palette_size(size: (f32, f32)) {
    let path = palette_size_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("txt.tmp");
    let content = format!("{},{}", size.0.round() as i32, size.1.round() as i32);
    if fs::write(&tmp, &content).is_ok() && fs::rename(&tmp, &path).is_err() {
        let _ = fs::write(&path, &content);
        let _ = fs::remove_file(&tmp);
    }
}

fn clear_palette_size() {
    let _ = fs::remove_file(palette_size_path());
}

fn save_usage(usage: &HashMap<String, u32>) {
    let mut text = String::new();
    for (path, count) in usage {
        text.push_str(&format!("{count}\t{path}\n"));
    }
    let path = usage_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("txt.tmp");
    if fs::write(&tmp, &text).is_ok() && fs::rename(&tmp, &path).is_err() {
        let _ = fs::write(&path, &text);
        let _ = fs::remove_file(&tmp);
    }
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

fn launch_entry_admin(entry: &StartEntry) {
    let wide: Vec<u16> = Path::new(&entry.path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let res = ShellExecuteW(
            HWND::default(),
            w!("runas"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
        let code = res.0 as isize;
        // SE_ERR_ACCESSDENIED (5) means the user clicked "No" on UAC: never pop up a second UAC prompt.
        if code <= 32 && code != 5 {
            if entry.is_uwp {
                // Fallback for packaged Store apps that do not support UAC elevation
                launch_entry(entry);
            } else if let Some(exe) = resolve_shortcut_exe(&entry.path) {
                // If ShellExecuteW rejects `runas` directly on a `.lnk`, elevate its resolved `.exe` target
                let exe_wide: Vec<u16> = Path::new(&exe)
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                ShellExecuteW(
                    HWND::default(),
                    w!("runas"),
                    PCWSTR(exe_wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOW,
                );
            }
        }
    }
}

fn open_file_path(path: &str) {
    let wide: Vec<u16> = Path::new(path)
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

fn reveal_path_in_explorer(path: &str) {
    let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let arg: Vec<u16> = format!("/select,\"{}\"", path)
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
}

fn open_containing_folder(entry: &StartEntry) {
    if entry.is_uwp {
        return;
    }
    reveal_path_in_explorer(&entry.path);
}

fn run_power_action(btn: FooterBtn) {
    match btn {
        FooterBtn::Settings => crate::request_open_settings(),
        FooterBtn::Lock => crate::system_info::lock_workstation(),
        FooterBtn::Sleep => crate::system_info::sleep_system(),
        FooterBtn::Restart => crate::system_info::restart_system(),
        FooterBtn::Shutdown => crate::system_info::shutdown_system(),
    }
}

fn empty_search_placeholder_left(text_left: f32, actions_open: bool) -> f32 {
    if actions_open {
        text_left
    } else {
        text_left + 4.0
    }
}

fn resize_grip_color(dark: bool, hot: bool) -> D2D1_COLOR_F {
    if crate::system_info::is_high_contrast() {
        let pal = palette(AccentPreset::Monochrome, dark, 100);
        return if hot { pal.accent } else { pal.fg };
    }
    if dark {
        crate::theme::rgba(1.0, 1.0, 1.0, if hot { 0.78 } else { 0.44 })
    } else {
        crate::theme::rgba(0.0, 0.0, 0.0, if hot { 0.78 } else { 0.46 })
    }
}

fn scrollbar_thumb_color(dark: bool) -> D2D1_COLOR_F {
    if crate::system_info::is_high_contrast() {
        let pal = palette(AccentPreset::Monochrome, dark, 100);
        return pal.muted;
    }
    if dark {
        crate::theme::rgba(1.0, 1.0, 1.0, 0.42)
    } else {
        crate::theme::rgba(0.0, 0.0, 0.0, 0.45)
    }
}

fn scrollbar_thumb_rect(
    list_right: f32,
    list_top: f32,
    view_h: f32,
    total_h: f32,
    scrolled: f32,
) -> Option<D2D_RECT_F> {
    let max_scroll = total_h - view_h;
    if max_scroll <= 0.5 {
        return None;
    }
    let thumb_h = (view_h * (view_h / total_h)).clamp(28.0, view_h);
    let ratio = (scrolled / max_scroll).clamp(0.0, 1.0);
    let ty = list_top + ratio * (view_h - thumb_h);
    Some(D2D_RECT_F {
        left: list_right + 3.0,
        top: ty,
        right: list_right + 7.0,
        bottom: ty + thumb_h,
    })
}

impl StartMenuState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0) * self.ui_scale
    }

    fn list_height(&self) -> f32 {
        (self.dip_h - FOOTER_H - LIST_TOP - LIST_BOTTOM_INSET).max(ROW_H)
    }

    fn action_panel_width(&self) -> f32 {
        ACTION_PANEL_W.min((self.dip_w * 0.42).max(190.0))
    }

    fn start_anim(&mut self) {
        if !crate::system_info::animations_enabled() {
            return;
        }
        self.last_anim_tick = Instant::now();
        if !self.anim_running {
            self.anim_running = true;
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_START_ANIM, 16, None);
            }
        }
    }

    fn set_selected(&mut self, idx: usize) {
        if self.selected_idx != idx {
            self.selected_idx = idx;
            if crate::system_info::animations_enabled() {
                self.start_anim();
            } else {
                self.sel_anim_y = self.selected_row_target_y();
            }
        }
    }

    fn actions_width(&self) -> f32 {
        // Animated panel + its 12px gap from the list
        self.actions_anim_w
    }

    fn list_rect(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: MARGIN,
            top: LIST_TOP,
            right: self.dip_w - MARGIN - self.actions_width(),
            bottom: self.dip_h - FOOTER_H - LIST_BOTTOM_INSET,
        }
    }

    fn actions_rect(&self) -> D2D_RECT_F {
        let right = self.dip_w - MARGIN;
        let max_bottom = self.dip_h - FOOTER_H - LIST_BOTTOM_INSET;
        let bottom = if self.actions.is_empty() {
            max_bottom
        } else {
            let needed_h =
                42.0 + (self.actions.len().saturating_sub(1) as f32) * ACTION_STEP + ACTION_ROW_H + 10.0;
            (LIST_TOP + needed_h).min(max_bottom)
        };
        D2D_RECT_F {
            left: right - self.action_panel_width(),
            top: LIST_TOP,
            right,
            bottom,
        }
    }

    /// Computes `(row_h, step)` for the Actions pane so all actions stay visible and clickable
    /// even when TinyStart is resized down to `MIN_MENU_H` (380 DIP).
    fn actions_row_metrics(&self) -> (f32, f32) {
        let count = self.actions.len();
        if count == 0 {
            return (ACTION_ROW_H, ACTION_STEP);
        }
        let ar = self.actions_rect();
        let avail = (ar.bottom - (ar.top + 42.0) - 6.0).max(24.0);
        let needed = (count.saturating_sub(1) as f32) * ACTION_STEP + ACTION_ROW_H;
        if needed <= avail {
            (ACTION_ROW_H, ACTION_STEP)
        } else {
            let step = (avail / count as f32).clamp(24.0, ACTION_STEP);
            let row_h = (step - 3.0).clamp(22.0, ACTION_ROW_H);
            (row_h, step)
        }
    }

    /// Computes the automatic height (in DIPs) needed to fit the current sections/rows,
    /// shrinking cleanly when sections are empty, hidden, or collapsed, while never
    /// exceeding `preferred_dip_h` (or `max_dip_h` for the monitor).
    fn compute_auto_dip_h(&self, max_dip_h: f32) -> f32 {
        let cap_h = self.preferred_dip_h.clamp(MIN_MENU_H, max_dip_h.max(MIN_MENU_H));
        // Compact pure search-bar mode when no sections are visible and query is empty
        if self.rows.is_empty() && self.query.trim().is_empty() && !self.actions_open {
            return MIN_AUTO_MENU_H.min(cap_h);
        }
        let list_needed = if self.rows.is_empty() {
            52.0
        } else {
            self.rows.iter().map(Self::row_height).sum::<f32>() + 4.0
        };
        let list_needed = if self.actions_open && !self.actions.is_empty() {
            let actions_h = 42.0
                + (self.actions.len().saturating_sub(1) as f32) * ACTION_STEP
                + ACTION_ROW_H
                + 10.0;
            list_needed.max(actions_h)
        } else {
            list_needed
        };
        (LIST_TOP + list_needed + LIST_BOTTOM_INSET + FOOTER_H).clamp(MIN_AUTO_MENU_H, cap_h)
    }

    fn finish_resize_or_drag(&mut self) {
        if let Some(edge) = self.resizing.take() {
            let moved = self.resize_moved;
            self.resize_moved = false;
            if moved {
                self.preferred_dip_h = self.dip_h.max(MIN_MENU_H);
                save_palette_size((self.dip_w, self.preferred_dip_h));
                if self.custom_pos.is_some() || edge.moves_left() || edge.moves_top() {
                    self.custom_pos = Some((self.target_x, self.target_y));
                    save_palette_pos((self.target_x, self.target_y));
                }
            }
        } else if self.dragging {
            self.dragging = false;
            self.custom_pos = Some((self.target_x, self.target_y));
            save_palette_pos((self.target_x, self.target_y));
        }
        self.drag_armed = false;
    }

    fn row_height(row: &Row) -> f32 {
        match row {
            Row::Header { .. } => HEADER_H,
            Row::Item(_) => ROW_H,
        }
    }

    /// (row_index, y, height) for rows starting at `from`, within the list viewport.
    fn row_positions(&self, from: usize) -> Vec<(usize, f32, f32)> {
        let mut out = Vec::new();
        let mut y = LIST_TOP;
        let bottom = self.dip_h - FOOTER_H - LIST_BOTTOM_INSET;
        for (i, row) in self.rows.iter().enumerate().skip(from) {
            let h = Self::row_height(row);
            if y + h > bottom && !out.is_empty() {
                break;
            }
            out.push((i, y, h));
            y += h;
        }
        out
    }

    fn selected_row_index(&self) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| matches!(r, Row::Item(i) if *i == self.selected_idx))
    }

    fn selected_row_target_y(&self) -> Option<f32> {
        for (row_idx, y, _h) in self.row_positions(self.scroll_row) {
            if let Row::Item(i) = self.rows[row_idx] {
                if i == self.selected_idx {
                    return Some(y);
                }
            }
        }
        None
    }

    fn clamp_scroll(&mut self) {
        self.scroll_row = self.scroll_row.min(self.rows.len().saturating_sub(1));
        let view_h = self.list_height();
        let mut remaining: f32 = self
            .rows
            .iter()
            .skip(self.scroll_row)
            .map(Self::row_height)
            .sum();
        while self.scroll_row > 0 {
            let prev_h = Self::row_height(&self.rows[self.scroll_row - 1]);
            if remaining + prev_h <= view_h {
                self.scroll_row -= 1;
                remaining += prev_h;
            } else {
                break;
            }
        }
    }

    fn ensure_selected_visible(&mut self) {
        let Some(sel_row) = self.selected_row_index() else {
            return;
        };
        // Include the section header immediately above `sel_row` when scrolling upward so row 0
        // and section headings never stay clipped off-screen.
        let top_target = if sel_row > 0 && matches!(self.rows.get(sel_row - 1), Some(Row::Header { .. })) {
            sel_row - 1
        } else {
            sel_row
        };
        if top_target < self.scroll_row {
            self.scroll_row = top_target;
            return;
        }
        // Advance until the selected row fits in the viewport
        while self.scroll_row < sel_row {
            let positions = self.row_positions(self.scroll_row);
            let visible_end = positions.last().map(|p| p.0).unwrap_or(self.scroll_row);
            if sel_row <= visible_end {
                break;
            }
            self.scroll_row += 1;
        }
    }

    fn move_selection(&mut self, delta: i32) {
        if self.items.is_empty() {
            return;
        }
        let cur = self.selected_idx as i32;
        let next = (cur + delta).clamp(0, self.items.len() as i32 - 1);
        let prev_scroll = self.scroll_row;
        self.selected_idx = next as usize;
        self.keyboard_nav = true;
        self.status = None;
        self.ensure_selected_visible();
        if self.scroll_row != prev_scroll || !crate::system_info::animations_enabled() {
            self.sel_anim_y = self.selected_row_target_y();
        } else {
            self.start_anim();
        }
        if self.actions_open {
            self.refresh_actions();
        }
    }

    fn push_section(&mut self, title: &str, items: &[PaletteItem], seen_paths: &mut HashSet<String>) {
        let mut fresh: Vec<PaletteItem> = Vec::new();
        for it in items {
            if let ItemKind::App(app_idx) = it.kind {
                let path = self.all_apps[app_idx].path.clone();
                if !seen_paths.insert(path) {
                    continue;
                }
            }
            fresh.push(it.clone());
        }
        if fresh.is_empty() {
            return;
        }
        let collapsible = self.query.trim().is_empty();
        let collapsed = collapsible && self.collapsed_sections.contains(title);
        self.rows.push(Row::Header {
            title: title.to_string(),
            collapsible,
            collapsed,
            count: fresh.len(),
        });
        if collapsed {
            return;
        }
        for it in fresh {
            let idx = self.items.len();
            self.items.push(it);
            self.rows.push(Row::Item(idx));
        }
    }

    fn toggle_section(&mut self, row_idx: usize) {
        let Some(Row::Header {
            title,
            collapsible: true,
            ..
        }) = self.rows.get(row_idx)
        else {
            return;
        };
        let key = title.clone();
        if !self.collapsed_sections.remove(&key) {
            self.collapsed_sections.insert(key);
        }
        save_collapsed_sections(&self.collapsed_sections);
        let prev_scroll = self.scroll_row;
        let prev_sel = self.selected_idx;
        self.rebuild_items();
        self.scroll_row = prev_scroll.min(self.rows.len().saturating_sub(1));
        self.clamp_scroll();
        if !self.items.is_empty() {
            self.selected_idx = prev_sel.min(self.items.len() - 1);
        }
        self.sel_anim_y = self.selected_row_target_y();
        self.hovered = None;
        self.request_paint();
    }

    fn app_item(&self, app_idx: usize) -> PaletteItem {
        let app = &self.all_apps[app_idx];
        PaletteItem {
            kind: ItemKind::App(app_idx),
            title: app.name.clone(),
            subtitle: if app.is_uwp {
                "Aplicación de Microsoft Store".to_string()
            } else {
                clean_shortcut_subtitle(&app.path)
            },
        }
    }

    fn rebuild_items(&mut self) {
        self.items.clear();
        self.rows.clear();
        self.actions_open = false;
        self.actions_anim_w = 0.0;
        let q = fold_diacritics(self.query.trim());
        let mut seen: HashSet<String> = HashSet::new();

        if q.is_empty() {
            // Fijadas (siempre primero para feedback inmediato al fijar)
            if self.sections.pinned && self.pinned_count > 0 {
                let pinned: Vec<PaletteItem> =
                    (0..self.pinned_count).map(|i| self.app_item(i)).collect();
                self.push_section("Fijadas", &pinned, &mut seen);
            }

            // Recientes (por uso)
            if self.sections.recent {
                let mut recent: Vec<usize> = (0..self.all_apps.len())
                    .filter(|&i| self.usage.get(&self.all_apps[i].path).copied().unwrap_or(0) > 0)
                    .collect();
                recent.sort_by_key(|&i| {
                    std::cmp::Reverse(self.usage.get(&self.all_apps[i].path).copied().unwrap_or(0))
                });
                recent.truncate(5);
                let recent_items: Vec<PaletteItem> = recent.iter().map(|&i| self.app_item(i)).collect();
                self.push_section("Recientes", &recent_items, &mut seen);
            }

            // Aplicaciones (preview: up to 12 non-pinned/non-recent apps so the section
            // never disappears even when 12+ apps are pinned or in Recents)
            if self.sections.apps {
                let preview: Vec<PaletteItem> = (0..self.all_apps.len())
                    .filter(|&i| !seen.contains(&self.all_apps[i].path))
                    .take(12)
                    .map(|i| self.app_item(i))
                    .collect();
                self.push_section("Aplicaciones", &preview, &mut seen);
            }

            // IA
            if self.sections.ai {
                let ai_items: Vec<PaletteItem> = AiProvider::all()
                    .iter()
                    .map(|&p| PaletteItem {
                        kind: ItemKind::Ai(p),
                        title: format!("Preguntar a {}", p.name()),
                        subtitle: format!("Abrir {} en el navegador", p.name()),
                    })
                    .collect();
                self.push_section("Inteligencia artificial", &ai_items, &mut seen);
            }

            // Comandos del sistema
            if self.sections.commands {
                let cmds: Vec<PaletteItem> = [
                    FooterBtn::Settings,
                    FooterBtn::Lock,
                    FooterBtn::Sleep,
                    FooterBtn::Restart,
                    FooterBtn::Shutdown,
                ]
                .iter()
                .map(|&b| PaletteItem {
                    kind: ItemKind::Command(b),
                    title: b.label().to_string(),
                    subtitle: b.subtitle().to_string(),
                })
                .collect();
                self.push_section("Comandos del sistema", &cmds, &mut seen);
            }

            // Más aplicaciones (the rest, after the preview above)
            if self.sections.more_apps {
                let all: Vec<PaletteItem> =
                    (0..self.all_apps.len()).map(|i| self.app_item(i)).collect();
                self.push_section("Más aplicaciones", &all, &mut seen);
            }
        } else {
            // Calculadora (incluye azúcar `19% de 250`, `250 + 19%`, `250 - 19%`)
            if let Some(calc) = eval_math_expr(&self.query) {
                let items = vec![PaletteItem {
                    title: format!("= {calc}"),
                    subtitle: "Calculadora · Enter para copiar el resultado".to_string(),
                    kind: ItemKind::Calc(calc),
                }];
                self.push_section("Calculadora", &items, &mut seen);
            }

            // URL directa / dominio / ms-settings: (estilo Spotlight / Raycast)
            if let Some(uri) = parse_direct_uri(&self.query) {
                let sub = if uri.to_lowercase().starts_with("ms-settings:") {
                    "Abrir página directa de Configuración de Windows"
                } else {
                    "Abrir sitio web en el navegador predeterminado"
                };
                let items = vec![PaletteItem {
                    title: format!("Abrir {uri}"),
                    subtitle: sub.to_string(),
                    kind: ItemKind::DirectUri(uri),
                }];
                self.push_section("Enlace directo", &items, &mut seen);
            }

            // Acciones rápidas del sistema (volumen, carpetas, ajustes, recargar apps, centrar)
            let quick = match_quick_actions(&self.query);
            if !quick.is_empty() {
                let qitems: Vec<PaletteItem> = quick
                    .into_iter()
                    .map(|(k, glyph, title, subtitle)| PaletteItem {
                        kind: ItemKind::Quick(k, glyph),
                        title,
                        subtitle,
                    })
                    .collect();
                self.push_section("Acciones rápidas", &qitems, &mut seen);
            }

            // Comando exacto (apagar, reiniciar, bloquear…)
            if let Some(cmd) = match_quick_command(&self.query) {
                let items = vec![PaletteItem {
                    kind: ItemKind::Command(cmd),
                    title: cmd.label().to_string(),
                    subtitle: cmd.subtitle().to_string(),
                }];
                self.push_section("Comando", &items, &mut seen);
            }

            // Aplicaciones coincidentes (nombre, palabra clave/exe stem, multi-palabra, siglas)
            let matched = match_apps(&self.all_apps, &q);
            let app_items: Vec<PaletteItem> = matched.iter().map(|&i| self.app_item(i)).collect();
            self.push_section("Aplicaciones", &app_items, &mut seen);

            // Archivos y carpetas locales (Desktop, Documentos, Descargas, Imágenes, Música, Vídeos)
            let file_matches = match_files(&self.files, &q, 5);
            let file_items: Vec<PaletteItem> = file_matches
                .into_iter()
                .map(|idx| {
                    let f = &self.files[idx];
                    PaletteItem {
                        kind: ItemKind::File(idx),
                        title: f.name.clone(),
                        subtitle: if f.is_dir {
                            format!("Carpeta · {}", f.parent_label)
                        } else {
                            f.parent_label.clone()
                        },
                    }
                })
                .collect();
            self.push_section("Archivos y carpetas", &file_items, &mut seen);

            // IA con la pregunta actual
            let prompt = self.query.trim().to_string();
            let ai_items: Vec<PaletteItem> = AiProvider::all()
                .iter()
                .map(|&p| PaletteItem {
                    kind: ItemKind::Ai(p),
                    title: format!("Preguntar a {}: {}", p.name(), prompt),
                    subtitle: if matches!(p, AiProvider::Gemini | AiProvider::Claude) {
                        "Copia la pregunta y abre el sitio (acepta pegado con Ctrl+V)".to_string()
                    } else {
                        format!("Abrir {} con esta pregunta", p.name())
                    },
                })
                .collect();
            self.push_section("Inteligencia artificial", &ai_items, &mut seen);

            // Buscador web
            let web_items = vec![PaletteItem {
                kind: ItemKind::Web(prompt.clone()),
                title: format!("Buscar en la web: {prompt}"),
                subtitle: "Abrir los resultados en el navegador predeterminado".to_string(),
            }];
            self.push_section("Web", &web_items, &mut seen);

            // Comandos coincidentes
            let cmd_items: Vec<PaletteItem> = [
                FooterBtn::Settings,
                FooterBtn::Lock,
                FooterBtn::Sleep,
                FooterBtn::Restart,
                FooterBtn::Shutdown,
            ]
            .iter()
            .filter(|b| {
                fold_diacritics(b.label()).contains(&q)
                    && match_quick_command(&self.query) != Some(**b)
            })
            .map(|&b| PaletteItem {
                kind: ItemKind::Command(b),
                title: b.label().to_string(),
                subtitle: b.subtitle().to_string(),
            })
            .collect();
            self.push_section("Comandos del sistema", &cmd_items, &mut seen);
        }

        self.selected_idx = 0;
        self.scroll_row = 0;
        self.sel_anim_y = self.selected_row_target_y();
    }

    fn refresh_actions(&mut self) {
        self.actions.clear();
        self.action_selected = 0;
        let Some(item) = self.items.get(self.selected_idx).cloned() else {
            self.actions_open = false;
            return;
        };
        match item.kind {
            ItemKind::App(app_idx) => {
                self.actions.push("Abrir".to_string());
                self.actions.push("Abrir como administrador".to_string());
                let app = &self.all_apps[app_idx];
                if app.is_pinned {
                    self.actions.push("Desfijar de Inicio y barra".to_string());
                } else {
                    self.actions.push("Fijar en Inicio y barra".to_string());
                }
                if !app.is_uwp {
                    self.actions.push("Abrir carpeta contenedora".to_string());
                    self.actions.push("Copiar ruta".to_string());
                }
                self.actions.push("Copiar nombre".to_string());
            }
            ItemKind::File(_) => {
                self.actions.push("Abrir".to_string());
                self.actions.push("Abrir ubicación del archivo".to_string());
                self.actions.push("Copiar ruta".to_string());
                self.actions.push("Copiar nombre".to_string());
            }
            ItemKind::Calc(_) => self.actions.push("Copiar resultado".to_string()),
            ItemKind::Command(_) => self.actions.push("Ejecutar comando".to_string()),
            ItemKind::Quick(_, _) => self.actions.push("Ejecutar acción".to_string()),
            ItemKind::DirectUri(_) => self.actions.push("Abrir enlace".to_string()),
            ItemKind::Ai(_) => self.actions.push("Abrir en el navegador".to_string()),
            ItemKind::Web(_) => self.actions.push("Buscar en el navegador".to_string()),
        }
    }

    fn open_actions(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.refresh_actions();
        self.actions_open = true;
        if crate::system_info::animations_enabled() {
            self.start_anim();
        } else {
            self.actions_anim_w = self.action_panel_width() + crate::theme::SPACE_MD;
        }
    }

    fn close_actions(&mut self) {
        if self.actions_open {
            self.actions_open = false;
            if crate::system_info::animations_enabled() {
                self.start_anim();
            } else {
                self.actions_anim_w = 0.0;
            }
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
        let btn_w = 36.0_f32;
        let btn_h = 36.0_f32;
        let gap = crate::theme::SPACE_SM;
        let total_w = btns.len() as f32 * btn_w + (btns.len() - 1) as f32 * gap;
        let start_x = self.dip_w - MARGIN - total_w;
        let y = self.dip_h - FOOTER_H + (FOOTER_H - btn_h) * 0.5;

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
        for (btn, r) in self.footer_buttons() {
            if dip_x >= r.left && dip_x <= r.right && dip_y >= r.top && dip_y <= r.bottom {
                return Some(HitTarget::Footer(btn));
            }
        }
        if self.actions_open {
            let ar = self.actions_rect();
            let (row_h, step) = self.actions_row_metrics();
            let mut y = ar.top + 42.0;
            for (i, _) in self.actions.iter().enumerate() {
                if y + row_h > ar.bottom {
                    break;
                }
                if dip_x >= ar.left && dip_x <= ar.right && dip_y >= y && dip_y <= y + row_h {
                    return Some(HitTarget::Action(i));
                }
                y += step;
            }
            return None;
        }
        let lr = self.list_rect();
        for (row_idx, y, h) in self.row_positions(self.scroll_row) {
            if dip_y < y || dip_y > y + h {
                continue;
            }
            if dip_x < lr.left || dip_x > lr.right {
                return None;
            }
            match &self.rows[row_idx] {
                Row::Header {
                    collapsible: true,
                    collapsed,
                    ..
                } => {
                    // Match paint(): never hit-test an unrendered orphaned expanded header at bottom
                    if !*collapsed && y + h + ROW_H > lr.bottom {
                        continue;
                    }
                    return Some(HitTarget::SectionHeader(row_idx));
                }
                Row::Item(item_idx) => {
                    let item_idx = *item_idx;
                    if matches!(self.items[item_idx].kind, ItemKind::App(_)) {
                        let r = D2D_RECT_F {
                            left: lr.left + crate::theme::SPACE_XS,
                            top: y + 3.0,
                            right: lr.right - crate::theme::SPACE_XS,
                            bottom: y + h - 3.0,
                        };
                        if point_in_rect(dip_x, dip_y, pin_button_rect(r)) {
                            return Some(HitTarget::PinItem(item_idx));
                        }
                    }
                    return Some(HitTarget::PaletteItem(item_idx));
                }
                _ => return None,
            }
        }
        None
    }

    fn reorder_pinned_partition(&mut self) {
        let mut pinned_part = Vec::new();
        let mut rest_part = Vec::new();
        for entry in self.all_apps.drain(..) {
            if entry.is_pinned {
                pinned_part.push(entry);
            } else {
                rest_part.push(entry);
            }
        }
        rest_part.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
        self.pinned_count = pinned_part.len();
        pinned_part.extend(rest_part);
        self.all_apps = pinned_part;
    }

    fn toggle_pin_item(&mut self, item_idx: usize) {
        let Some(&ItemKind::App(app_idx)) = self.items.get(item_idx).map(|it| &it.kind) else {
            return;
        };
        let Some(app) = self.all_apps.get(app_idx).cloned() else {
            return;
        };
        let resolved = resolve_pin_path(&app);
        let app_path_lower = app.path.to_lowercase();
        let resolved_lower = resolved.to_lowercase();
        let mut cfg = Config::load();
        let now_pinned = if app.is_pinned {
            cfg.pinned.retain(|p| {
                let pl = p.exe_path.to_lowercase();
                pl != app_path_lower
                    && pl != resolved_lower
                    && fold_diacritics(&p.name) != app.name_lower
            });
            false
        } else {
            let exists = cfg.pinned.iter().any(|p| {
                let pl = p.exe_path.to_lowercase();
                pl == resolved_lower
                    || pl == app_path_lower
                    || fold_diacritics(&p.name) == app.name_lower
            });
            if !exists {
                cfg.pinned.push(PinnedApp {
                    name: app.name.clone(),
                    exe_path: resolved.clone(),
                });
            }
            true
        };
        let _ = cfg.save();
        self.pinned = cfg.pinned;
        // Update all entries representing this app (including any pinned TinyBar alias with same exe path)
        for entry in &mut self.all_apps {
            let ep = entry.path.to_lowercase();
            let ep_res = if !entry.is_uwp && ep.ends_with(".lnk") {
                resolve_shortcut_exe(&entry.path).map(|s| s.to_lowercase())
            } else {
                None
            };
            if ep == app_path_lower
                || ep == resolved_lower
                || ep_res.as_deref() == Some(resolved_lower.as_str())
                || ep_res.as_deref() == Some(app_path_lower.as_str())
                || entry.name_lower == app.name_lower
            {
                entry.is_pinned = now_pinned;
            }
        }
        self.reorder_pinned_partition();
        let target_path = app_path_lower;
        let prev_selected = self.selected_idx;
        let prev_scroll = self.scroll_row;
        self.rebuild_items();
        if !self.items.is_empty() {
            if let Some(new_idx) = self.items.iter().position(|it| {
                matches!(it.kind, ItemKind::App(i) if self.all_apps.get(i).is_some_and(|a| a.path.to_lowercase() == target_path))
            }) {
                self.selected_idx = new_idx;
                self.ensure_selected_visible();
            } else {
                self.selected_idx = prev_selected.min(self.items.len() - 1);
                self.scroll_row = prev_scroll.min(self.rows.len().saturating_sub(1));
            }
        }
        self.clamp_scroll();
        self.status = Some(if now_pinned {
            format!("«{}» fijada en Inicio y barra", app.name)
        } else {
            format!("«{}» desfijada de Inicio y barra", app.name)
        });
        notify_config_updated();
        self.request_paint();
    }

    fn note_usage(&mut self, path: &str) {
        *self.usage.entry(path.to_string()).or_insert(0) += 1;
        save_usage(&self.usage);
    }

    /// Prepares an item activation without running synchronous Win32/ShellExecuteW inside the RefCell borrow.
    /// Returns `(should_close, deferred_op)` so the caller executes the Win32 action AFTER dropping `START_STATE` (Invariant 1).
    fn activate_item(&mut self, item_idx: usize, as_admin: bool) -> (bool, DeferredStartOp) {
        let Some(item) = self.items.get(item_idx).cloned() else {
            return (false, DeferredStartOp::None);
        };
        self.status = None;
        match item.kind {
            ItemKind::Calc(ref result) => (true, DeferredStartOp::CopyText(result.clone())),
            ItemKind::Command(btn) => (true, DeferredStartOp::PowerAction(btn)),
            ItemKind::Quick(qkind, _) => match qkind {
                QuickActionKind::OpenUri(uri) => (true, DeferredStartOp::OpenUri(uri.to_string())),
                QuickActionKind::ToggleMute => {
                    self.status = Some("Estado de silencio actualizado".to_string());
                    (false, DeferredStartOp::ToggleMute)
                }
                QuickActionKind::SetVolume(pct) => {
                    self.status = Some(format!("Volumen ajustado a {pct}%"));
                    (false, DeferredStartOp::SetVolume(pct))
                }
                QuickActionKind::ReloadApps => {
                    let latest = Config::load();
                    let (apps, pinned_cnt) = scan_start_apps(&latest.pinned);
                    self.pinned = latest.pinned;
                    self.all_apps = apps;
                    self.pinned_count = pinned_cnt;
                    let missing: Vec<String> = self
                        .all_apps
                        .iter()
                        .filter(|a| !self.bitmaps.contains_key(&a.path))
                        .map(|a| a.path.clone())
                        .collect();
                    if !missing.is_empty() {
                        spawn_icon_warmer(self.hwnd, missing);
                    }
                    spawn_files_scan(self.hwnd);
                    self.query.clear();
                    self.rebuild_items();
                    self.status = Some(format!("{} aplicaciones actualizadas", self.all_apps.len()));
                    (false, DeferredStartOp::None)
                }
                QuickActionKind::CenterPalette => {
                    clear_palette_pos();
                    clear_palette_size();
                    self.custom_pos = None;
                    let sc = self.scale();
                    let mon = crate::taskbar_native::monitor_rect_at(
                        self.target_x + self.px_w as i32 / 2,
                        self.target_y + self.px_h as i32 / 2,
                    );
                    let mw = (mon.right - mon.left).max(320);
                    let mh = (mon.bottom - mon.top).max(240);
                    let max_dip_w = (mw as f32 / sc - 24.0).max(MIN_MENU_W);
                    let max_dip_h = (mh as f32 / sc - 24.0).max(MIN_MENU_H);
                    self.dip_w = MENU_W.clamp(MIN_MENU_W, max_dip_w);
                    self.preferred_dip_h = MENU_H.clamp(MIN_MENU_H, max_dip_h);
                    self.dip_h = self.compute_auto_dip_h(max_dip_h);
                    let px_w = (self.dip_w * sc).round() as i32;
                    let px_h = (self.dip_h * sc).round() as i32;
                    let lift = (24.0 * sc).round() as i32;
                    let nx = mon.left + (mw - px_w) / 2;
                    let ny = (mon.top + (mh - px_h) / 2 - lift).clamp(
                        mon.top + 10,
                        (mon.bottom - px_h - 10).max(mon.top + 10),
                    );
                    self.target_x = nx;
                    self.target_y = ny;
                    self.px_w = px_w.max(1) as u32;
                    self.px_h = px_h.max(1) as u32;
                    self.target_dip_h = self.dip_h;
                    self.slide_px = 0;
                    self.anim_running = false;
                    self.sel_anim_y = self.selected_row_target_y();
                    unsafe {
                        let _ = self.rt.Resize(&D2D_SIZE_U {
                            width: self.px_w,
                            height: self.px_h,
                        });
                    }
                    self.clamp_scroll();
                    self.status = Some("Posición y tamaño restablecidos".to_string());
                    (
                        false,
                        DeferredStartOp::ResetGeometry(self.hwnd, nx, ny, px_w, px_h),
                    )
                }
            },
            ItemKind::DirectUri(ref uri) => (true, DeferredStartOp::OpenUri(uri.clone())),
            ItemKind::Ai(provider) => (
                true,
                DeferredStartOp::OpenAi(provider, self.query.trim().to_string()),
            ),
            ItemKind::Web(ref prompt) => (
                true,
                DeferredStartOp::OpenUri(format!(
                    "https://www.google.com/search?q={}",
                    url_encode(prompt)
                )),
            ),
            ItemKind::App(app_idx) => {
                let Some(app) = self.all_apps.get(app_idx).cloned() else {
                    return (false, DeferredStartOp::None);
                };
                self.note_usage(&app.path);
                (true, DeferredStartOp::LaunchApp(app, as_admin))
            }
            ItemKind::File(file_idx) => {
                let Some(file) = self.files.get(file_idx) else {
                    return (false, DeferredStartOp::None);
                };
                (true, DeferredStartOp::OpenFile(file.path.clone()))
            }
        }
    }

    fn run_action(&mut self, action_idx: usize) -> (bool, DeferredStartOp) {
        let Some(item) = self.items.get(self.selected_idx).cloned() else {
            return (false, DeferredStartOp::None);
        };
        let Some(action) = self.actions.get(action_idx).cloned() else {
            return (false, DeferredStartOp::None);
        };
        match item.kind {
            ItemKind::App(app_idx) => {
                let Some(app) = self.all_apps.get(app_idx).cloned() else {
                    return (false, DeferredStartOp::None);
                };
                match action.as_str() {
                    "Abrir" => {
                        self.note_usage(&app.path);
                        (true, DeferredStartOp::LaunchApp(app, false))
                    }
                    "Fijar en Inicio y barra" | "Desfijar de Inicio y barra" => {
                        self.toggle_pin_item(self.selected_idx);
                        (false, DeferredStartOp::None)
                    }
                    "Abrir como administrador" => {
                        self.note_usage(&app.path);
                        (true, DeferredStartOp::LaunchApp(app, true))
                    }
                    "Abrir carpeta contenedora" => (true, DeferredStartOp::OpenFolder(app)),
                    "Copiar ruta" => {
                        self.status = Some("Ruta copiada al portapapeles".to_string());
                        (false, DeferredStartOp::CopyText(app.path))
                    }
                    "Copiar nombre" => {
                        self.status = Some("Nombre copiado al portapapeles".to_string());
                        (false, DeferredStartOp::CopyText(app.name))
                    }
                    _ => (false, DeferredStartOp::None),
                }
            }
            ItemKind::File(file_idx) => {
                let Some(file) = self.files.get(file_idx).cloned() else {
                    return (false, DeferredStartOp::None);
                };
                match action.as_str() {
                    "Abrir" => (true, DeferredStartOp::OpenFile(file.path)),
                    "Abrir ubicación del archivo" => (true, DeferredStartOp::RevealFile(file.path)),
                    "Copiar ruta" => {
                        self.status = Some("Ruta copiada al portapapeles".to_string());
                        (false, DeferredStartOp::CopyText(file.path))
                    }
                    "Copiar nombre" => {
                        self.status = Some("Nombre copiado al portapapeles".to_string());
                        (false, DeferredStartOp::CopyText(file.name))
                    }
                    _ => (false, DeferredStartOp::None),
                }
            }
            ItemKind::Calc(ref result) => (true, DeferredStartOp::CopyText(result.clone())),
            ItemKind::Command(_) | ItemKind::Quick(_, _) | ItemKind::DirectUri(_) => {
                self.activate_item(self.selected_idx, false)
            }
            ItemKind::Ai(provider) => (
                true,
                DeferredStartOp::OpenAi(provider, self.query.trim().to_string()),
            ),
            ItemKind::Web(ref prompt) => (
                true,
                DeferredStartOp::OpenUri(format!(
                    "https://www.google.com/search?q={}",
                    url_encode(prompt)
                )),
            ),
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
                dpiX: self.dpi * self.ui_scale,
                dpiY: self.dpi * self.ui_scale,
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
                rt.SetDpi(self.dpi * self.ui_scale, self.dpi * self.ui_scale);
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                self.rt = rt;
                self.bitmaps.clear();
                if let Ok(mut g) = bg_icon_cache().lock() {
                    g.clear();
                }
                let paths: Vec<String> = self.all_apps.iter().map(|a| a.path.clone()).collect();
                spawn_icon_warmer(self.hwnd, paths);
                self.request_paint();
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
        let w = self.dip_w;
        let h = self.dip_h;

        // Upload already-decoded icons from background cache (ZERO blocking COM/disk calls in WM_PAINT!)
        // Take the CPU-side RGBA buffer on upload so pixels are not duplicated in RAM after GPU upload.
        if let Ok(mut guard) = bg_icon_cache().try_lock() {
            for (row_idx, _, _) in self.row_positions(self.scroll_row) {
                if let Row::Item(item_idx) = self.rows[row_idx] {
                    if let Some(PaletteItem {
                        kind: ItemKind::App(app_idx),
                        ..
                    }) = self.items.get(item_idx)
                    {
                        let path = &self.all_apps[*app_idx].path;
                        if !self.bitmaps.contains_key(path) {
                            if let Some(slot) = guard.get_mut(path) {
                                let bmp = slot
                                    .take()
                                    .and_then(|rgba| rgba.to_d2d_bitmap(&self.rt));
                                self.bitmaps.insert(path.clone(), bmp);
                            }
                        }
                    }
                }
            }
        }

        let pal = palette(self.accent, dark, self.glass_opacity);
        unsafe {
            self.rt.BeginDraw();

            // Match taskbar backdrop & opacity 1:1 (Glass, Acrylic, Mica, Mica Alt, Solid)
            if self.material == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(self.material) {
                self.rt.Clear(Some(&crate::theme::rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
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
            // High-contrast foreground for use ON accent/brand fills.
            // (surface_brush here was the bug: card_bg is ~5% white in dark mode -> invisible text)
            let accent_fg = pal.accent_fg;
            let Ok(accent_fg_brush) = self.rt.CreateSolidColorBrush(&accent_fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            // Always white on fixed saturated brand tiles (ChatGPT/Copilot/Gemini/Claude),
            // regardless of the user's chosen accent preset luminance.
            let brand_fg = D2D1_COLOR_F {
                r: 0.98,
                g: 0.99,
                b: 1.0,
                a: 1.0,
            };
            let Ok(brand_fg_brush) = self.rt.CreateSolidColorBrush(&brand_fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(chatgpt_brush) = self.rt.CreateSolidColorBrush(&AiProvider::ChatGpt.color(), None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(copilot_brush) = self.rt.CreateSolidColorBrush(&AiProvider::Copilot.color(), None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(gemini_brush) = self.rt.CreateSolidColorBrush(&AiProvider::Gemini.color(), None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(claude_brush) = self.rt.CreateSolidColorBrush(&AiProvider::Claude.color(), None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            // 0. Outer glass rim + top specular highlight (matches Settings/Calendar/Tray)
            let outer_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: crate::theme::RADIUS_SM,
                radiusY: crate::theme::RADIUS_SM,
            };
            self.rt
                .DrawRoundedRectangle(&outer_rr, &border_brush, 1.0, None);
            if let Ok(spec_brush) = self.rt.CreateSolidColorBrush(&pal.specular_top, None) {
                self.rt.DrawLine(
                    D2D_POINT_2F { x: 12.0, y: 0.5 },
                    D2D_POINT_2F {
                        x: w - 12.0,
                        y: 0.5,
                    },
                    &spec_brush,
                    1.0,
                    None,
                );
            }

            // 1. Search bar pill (2026/27: page margin, 48px tall, RADIUS_LG)
            let search_rect = D2D_RECT_F {
                left: MARGIN,
                top: SEARCH_TOP,
                right: w - MARGIN,
                bottom: SEARCH_TOP + SEARCH_H,
            };
            let search_rr = D2D1_ROUNDED_RECT {
                rect: search_rect,
                radiusX: crate::theme::RADIUS_LG,
                radiusY: crate::theme::RADIUS_LG,
            };
            self.rt.FillRoundedRectangle(&search_rr, &surface_brush);
            // Focus clarity: dim search border while Actions pane holds keyboard focus
            self.rt.DrawRoundedRectangle(
                &search_rr,
                if self.actions_open {
                    &border_brush
                } else {
                    &accent_brush
                },
                if self.actions_open { 1.0 } else { 1.25 },
                None,
            );

            draw_text(
                &self.rt,
                &self.icon_fmt,
                "\u{E721}",
                D2D_RECT_F {
                    left: MARGIN + crate::theme::SPACE_MD,
                    top: SEARCH_TOP,
                    right: MARGIN + crate::theme::SPACE_MD + crate::theme::SPACE_XXL,
                    bottom: SEARCH_TOP + SEARCH_H,
                },
                &accent_brush,
                false,
            );

            // Keyboard hint chips (hide gracefully when user shrinks palette below 580 DIP)
            let show_chips = w >= 580.0;
            let hints = [("↵ Enter", 66.0_f32), ("Tab", 42.0_f32), ("Esc", 40.0_f32)];
            let chip_gap = crate::theme::SPACE_SM;
            let chip_total: f32 = hints.iter().map(|(_, cw)| *cw).sum::<f32>()
                + chip_gap * (hints.len() as f32 - 1.0);
            let chips_x = w - MARGIN - crate::theme::SPACE_MD - chip_total;

            let text_rect = D2D_RECT_F {
                left: MARGIN + crate::theme::SPACE_MD + crate::theme::SPACE_XXL + crate::theme::SPACE_SM,
                top: SEARCH_TOP,
                right: if show_chips {
                    chips_x - crate::theme::SPACE_MD
                } else {
                    w - MARGIN - crate::theme::SPACE_MD
                },
                bottom: SEARCH_TOP + SEARCH_H,
            };
            if self.query.is_empty() {
                if !self.actions_open {
                    self.rt.DrawLine(
                        D2D_POINT_2F {
                            x: text_rect.left,
                            y: SEARCH_TOP + 10.0,
                        },
                        D2D_POINT_2F {
                            x: text_rect.left,
                            y: SEARCH_TOP + SEARCH_H - 10.0,
                        },
                        &accent_brush,
                        1.5,
                        None,
                    );
                }
                let placeholder_rect = D2D_RECT_F {
                    left: empty_search_placeholder_left(text_rect.left, self.actions_open),
                    ..text_rect
                };
                draw_text(
                    &self.rt,
                    &self.search_fmt,
                    "Buscar apps, comandos o IA…",
                    placeholder_rect,
                    &muted_brush,
                    true,
                );
            } else if self.query_all_selected {
                let avail_w = (text_rect.right - text_rect.left).max(1.0);
                let wide: Vec<u16> = self.query.encode_utf16().collect();
                let measured_w = self
                    ._dwrite
                    .CreateTextLayout(&wide, &self.search_fmt, avail_w, SEARCH_H)
                    .ok()
                    .and_then(|layout| {
                        let mut m = DWRITE_TEXT_METRICS::default();
                        layout
                            .GetMetrics(&mut m)
                            .ok()
                            .map(|_| m.widthIncludingTrailingWhitespace)
                    })
                    .unwrap_or_else(|| self.query.chars().count() as f32 * 8.0)
                    .min(avail_w);
                let sel_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: (text_rect.left - 2.0).max(search_rect.left + 4.0),
                        top: SEARCH_TOP + (SEARCH_H - 26.0) * 0.5,
                        right: (text_rect.left + measured_w + 3.0).min(text_rect.right),
                        bottom: SEARCH_TOP + (SEARCH_H + 26.0) * 0.5,
                    },
                    radiusX: 4.0,
                    radiusY: 4.0,
                };
                if let Ok(sel_brush) = self.rt.CreateSolidColorBrush(
                    &crate::theme::rgba(pal.accent.r, pal.accent.g, pal.accent.b, 0.35),
                    None,
                ) {
                    self.rt.FillRoundedRectangle(&sel_rr, &sel_brush);
                }
                draw_text(&self.rt, &self.search_fmt, &self.query, text_rect, &fg_brush, true);
            } else {
                let shown = format!("{}|", self.query);
                draw_text(&self.rt, &self.search_fmt, &shown, text_rect, &fg_brush, true);
            }

            // Keyboard hints inside the search pill (right side, centered with hairline border)
            if show_chips {
                let mut hx = chips_x;
                for (hint, chip_w) in hints {
                    let chip = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: hx,
                            top: SEARCH_TOP + (SEARCH_H - 24.0) * 0.5,
                            right: hx + chip_w,
                            bottom: SEARCH_TOP + (SEARCH_H - 24.0) * 0.5 + 24.0,
                        },
                        radiusX: crate::theme::RADIUS_SM,
                        radiusY: crate::theme::RADIUS_SM,
                    };
                    self.rt.FillRoundedRectangle(&chip, &footer_brush);
                    self.rt
                        .DrawRoundedRectangle(&chip, &border_brush, 1.0, None);
                    draw_text(
                        &self.rt,
                        &self.avatar_fmt,
                        hint,
                        chip.rect,
                        &muted_brush,
                        false,
                    );
                    hx += chip_w + chip_gap;
                }
            }

            // 2. Palette list
            let lr = self.list_rect();
            if self.rows.is_empty() {
                if !self.query.trim().is_empty() {
                    draw_text(
                        &self.rt,
                        &self.search_fmt,
                        "Sin resultados para esta búsqueda",
                        D2D_RECT_F {
                            left: lr.left + crate::theme::SPACE_LG,
                            top: lr.top + crate::theme::SPACE_MD,
                            right: lr.right,
                            bottom: lr.top + 64.0,
                        },
                        &muted_brush,
                        true,
                    );
                }
            } else {
                if let Some(target_y) = self.selected_row_target_y() {
                    let draw_y = self.sel_anim_y.unwrap_or(target_y);
                    let sel_r = D2D_RECT_F {
                        left: lr.left + crate::theme::SPACE_XS,
                        top: draw_y + 3.0,
                        right: lr.right - crate::theme::SPACE_XS,
                        bottom: draw_y + ROW_H - 3.0,
                    };
                    self.rt
                        .PushAxisAlignedClip(&lr, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let rr = D2D1_ROUNDED_RECT {
                        rect: sel_r,
                        radiusX: crate::theme::RADIUS_MD,
                        radiusY: crate::theme::RADIUS_MD,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hover_brush);
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: sel_r.left,
                            top: sel_r.top + crate::theme::SPACE_MD,
                            right: sel_r.left + 3.0,
                            bottom: sel_r.bottom - crate::theme::SPACE_MD,
                        },
                        radiusX: 1.5,
                        radiusY: 1.5,
                    };
                    self.rt.FillRoundedRectangle(&bar, &accent_brush);
                    self.rt.PopAxisAlignedClip();
                }

                for (row_idx, y, row_h) in self.row_positions(self.scroll_row) {
                    match &self.rows[row_idx] {
                        Row::Header {
                            title,
                            collapsible,
                            collapsed,
                            count,
                        } => {
                            // Avoid orphaned expanded section header at the bottom without its first item visible
                            if !*collapsed && y + row_h + ROW_H > lr.bottom {
                                continue;
                            }
                            let hdr_rect = D2D_RECT_F {
                                left: lr.left + crate::theme::SPACE_XS,
                                top: y + 2.0,
                                right: lr.right - crate::theme::SPACE_XS,
                                bottom: y + row_h - 2.0,
                            };
                            let is_hdr_hov =
                                *collapsible && self.hovered == Some(HitTarget::SectionHeader(row_idx));
                            if is_hdr_hov {
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: hdr_rect,
                                    radiusX: crate::theme::RADIUS_SM,
                                    radiusY: crate::theme::RADIUS_SM,
                                };
                                self.rt.FillRoundedRectangle(&rr, &hover_brush);
                            }
                            let display_label = if *collapsible {
                                format!("{} · {}", title.to_uppercase(), count)
                            } else {
                                title.to_uppercase()
                            };
                            draw_text(
                                &self.rt,
                                &self.header_fmt,
                                &display_label,
                                D2D_RECT_F {
                                    left: lr.left + crate::theme::SPACE_LG,
                                    top: y,
                                    right: lr.right - 36.0,
                                    bottom: y + row_h,
                                },
                                if is_hdr_hov { &fg_brush } else { &muted_brush },
                                true,
                            );
                            if *collapsible {
                                let chevron = if *collapsed { "\u{E76C}" } else { "\u{E70D}" };
                                draw_text(
                                    &self.rt,
                                    &self.icon_fmt,
                                    chevron,
                                    D2D_RECT_F {
                                        left: lr.right - 34.0,
                                        top: y,
                                        right: lr.right - crate::theme::SPACE_SM,
                                        bottom: y + row_h,
                                    },
                                    if is_hdr_hov { &accent_brush } else { &muted_brush },
                                    false,
                                );
                            }
                        }
                        Row::Item(item_idx) => {
                            let item = &self.items[*item_idx];
                            let r = D2D_RECT_F {
                                left: lr.left + crate::theme::SPACE_XS,
                                top: y + 3.0,
                                right: lr.right - crate::theme::SPACE_XS,
                                bottom: y + row_h - 3.0,
                            };
                            let is_hovered = matches!(
                                self.hovered,
                                Some(HitTarget::PaletteItem(i) | HitTarget::PinItem(i)) if i == *item_idx
                            );
                            let is_selected = *item_idx == self.selected_idx;
                            // Hover fill for non-selected items (selected pill + accent bar animate smoothly above)
                            if is_hovered && !is_selected {
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: r,
                                    radiusX: crate::theme::RADIUS_MD,
                                    radiusY: crate::theme::RADIUS_MD,
                                };
                                self.rt.FillRoundedRectangle(&rr, &hover_brush);
                            }

                            // Tile (squircle icon tile / glyph / initials)
                            let tile_x = r.left + crate::theme::SPACE_MD;
                            let tile_y = r.top + (r.bottom - r.top - TILE_SIZE) * 0.5;
                            let tile = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: tile_x,
                                    top: tile_y,
                                    right: tile_x + TILE_SIZE,
                                    bottom: tile_y + TILE_SIZE,
                                },
                                radiusX: TILE_RADIUS,
                                radiusY: TILE_RADIUS,
                            };
                            let tile_rect = tile.rect;
                            match &item.kind {
                                ItemKind::App(app_idx) => {
                                    let app = &self.all_apps[*app_idx];
                                    if let Some(Some(bmp)) = self.bitmaps.get(&app.path) {
                                        self.rt.FillRoundedRectangle(&tile, &surface_brush);
                                        let icon_inset = (TILE_SIZE - ICON_SIZE) * 0.5;
                                        self.rt.DrawBitmap(
                                            bmp,
                                            Some(&D2D_RECT_F {
                                                left: tile_x + icon_inset,
                                                top: tile_y + icon_inset,
                                                right: tile_x + icon_inset + ICON_SIZE,
                                                bottom: tile_y + icon_inset + ICON_SIZE,
                                            }),
                                            1.0,
                                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                            None,
                                        );
                                    } else {
                                        self.rt.FillRoundedRectangle(&tile, &surface_brush);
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
                                            tile_rect,
                                            &accent_brush,
                                            false,
                                        );
                                    }
                                }
                                ItemKind::Calc(_) => {
                                    self.rt.FillRoundedRectangle(&tile, &accent_brush);
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        "\u{E8EF}",
                                        tile_rect,
                                        &accent_fg_brush,
                                        false,
                                    );
                                }
                                ItemKind::Command(btn) => {
                                    let b = if btn.destructive() {
                                        &danger_brush
                                    } else {
                                        &surface_brush
                                    };
                                    self.rt.FillRoundedRectangle(&tile, b);
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        btn.glyph(),
                                        tile_rect,
                                        &fg_brush,
                                        false,
                                    );
                                }
                                ItemKind::Ai(provider) => {
                                    let provider_brush = match provider {
                                        AiProvider::ChatGpt => &chatgpt_brush,
                                        AiProvider::Copilot => &copilot_brush,
                                        AiProvider::Gemini => &gemini_brush,
                                        AiProvider::Claude => &claude_brush,
                                    };
                                    self.rt.FillRoundedRectangle(&tile, provider_brush);
                                    draw_text(
                                        &self.rt,
                                        &self.avatar_fmt,
                                        provider.tile(),
                                        tile_rect,
                                        &brand_fg_brush,
                                        false,
                                    );
                                }
                                ItemKind::Quick(_, glyph) => {
                                    self.rt.FillRoundedRectangle(&tile, &surface_brush);
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        glyph,
                                        tile_rect,
                                        &accent_brush,
                                        false,
                                    );
                                }
                                ItemKind::DirectUri(_) => {
                                    self.rt.FillRoundedRectangle(&tile, &surface_brush);
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        "\u{E71B}", // Link
                                        tile_rect,
                                        &accent_brush,
                                        false,
                                    );
                                }
                                ItemKind::Web(_) => {
                                    self.rt.FillRoundedRectangle(&tile, &surface_brush);
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        "\u{E774}",
                                        tile_rect,
                                        &accent_brush,
                                        false,
                                    );
                                }
                                ItemKind::File(file_idx) => {
                                    self.rt.FillRoundedRectangle(&tile, &surface_brush);
                                    let glyph = self
                                        .files
                                        .get(*file_idx)
                                        .map(|f| file_entry_glyph(f.is_dir, &f.name))
                                        .unwrap_or("\u{E8A5}");
                                    draw_text(
                                        &self.rt,
                                        &self.icon_fmt,
                                        glyph,
                                        tile_rect,
                                        &accent_brush,
                                        false,
                                    );
                                }
                            }

                            // Title + subtitle (12px tile gap, 8px text inset; reserve room for pin button on apps)
                            let text_x = tile_x + TILE_SIZE + crate::theme::SPACE_MD;
                            let is_app_row = matches!(item.kind, ItemKind::App(_));
                            let text_right = if is_app_row {
                                r.right - 72.0
                            } else {
                                r.right - 36.0
                            };
                            draw_text(
                                &self.rt,
                                &self.title_fmt,
                                &item.title,
                                D2D_RECT_F {
                                    left: text_x,
                                    top: r.top + crate::theme::SPACE_SM,
                                    right: text_right,
                                    bottom: r.top + 28.0,
                                },
                                &fg_brush,
                                true,
                            );
                            draw_text(
                                &self.rt,
                                &self.subtitle_fmt,
                                &item.subtitle,
                                D2D_RECT_F {
                                    left: text_x,
                                    top: r.top + 28.0,
                                    right: text_right,
                                    bottom: r.bottom - crate::theme::SPACE_SM,
                                },
                                &muted_brush,
                                true,
                            );

                            // Inline pin button for App rows (always visible when pinned; hover/select when unpinned)
                            if let ItemKind::App(app_idx) = item.kind {
                                let app_pinned = self
                                    .all_apps
                                    .get(app_idx)
                                    .map(|a| a.is_pinned)
                                    .unwrap_or(false);
                                let pin_hovered =
                                    self.hovered == Some(HitTarget::PinItem(*item_idx));
                                if app_pinned || is_selected || is_hovered {
                                    let pr = pin_button_rect(r);
                                    if pin_hovered {
                                        let pill = D2D1_ROUNDED_RECT {
                                            rect: pr,
                                            radiusX: crate::theme::RADIUS_SM,
                                            radiusY: crate::theme::RADIUS_SM,
                                        };
                                        self.rt.FillRoundedRectangle(&pill, &surface_brush);
                                        self.rt.DrawRoundedRectangle(
                                            &pill,
                                            if app_pinned {
                                                &accent_brush
                                            } else {
                                                &border_brush
                                            },
                                            1.0,
                                            None,
                                        );
                                    }
                                    let glyph = if app_pinned && pin_hovered {
                                        "\u{E77A}" // UnPin
                                    } else {
                                        "\u{E718}" // Pin
                                    };
                                    let brush = if app_pinned || pin_hovered {
                                        &accent_brush
                                    } else {
                                        &muted_brush
                                    };
                                    draw_text(&self.rt, &self.icon_fmt, glyph, pr, brush, false);
                                }
                            }

                            // "›" affordance hint for the actions pane
                            if is_selected && !self.actions_open {
                                draw_text(
                                    &self.rt,
                                    &self.icon_fmt,
                                    "\u{E76C}",
                                    D2D_RECT_F {
                                        left: r.right - 32.0,
                                        top: r.top,
                                        right: r.right - crate::theme::SPACE_SM,
                                        bottom: r.bottom,
                                    },
                                    &muted_brush,
                                    false,
                                );
                            }
                        }
                    }
                }

                // Vertical scrollbar rendered along the list right edge / left of Actions divider
                // whenever the list overflows, regardless of whether Actions is open.
                let total_h: f32 = self.rows.iter().map(Self::row_height).sum();
                let view_h = self.list_height();
                let scrolled: f32 = self
                    .rows
                    .iter()
                    .take(self.scroll_row)
                    .map(Self::row_height)
                    .sum();
                if let Some(sb_rect) =
                    scrollbar_thumb_rect(lr.right, lr.top, view_h, total_h, scrolled)
                {
                    let sb_col = scrollbar_thumb_color(self.dark);
                    if let Ok(sb_brush) = self.rt.CreateSolidColorBrush(&sb_col, None) {
                        let sb_rr = D2D1_ROUNDED_RECT {
                            rect: sb_rect,
                            radiusX: 2.0,
                            radiusY: 2.0,
                        };
                        self.rt.FillRoundedRectangle(&sb_rr, &sb_brush);
                    }
                }
            }

            // 3. Actions pane (Tab / right click) with smooth lateral slide
            if self.actions_anim_w > 1.0 && !self.actions.is_empty() {
                let full_aw = self.action_panel_width() + crate::theme::SPACE_MD;
                let offset_x = (full_aw - self.actions_anim_w).max(0.0);
                let clip_left = (self.dip_w - MARGIN - self.actions_anim_w
                    + crate::theme::SPACE_MD
                    - 2.0)
                    .max(MARGIN);
                self.rt.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: clip_left,
                        top: LIST_TOP - 2.0,
                        right: self.dip_w - MARGIN + 2.0,
                        bottom: self.dip_h - FOOTER_H,
                    },
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
                if offset_x > 0.1 {
                    self.rt.SetTransform(&Matrix3x2::translation(offset_x, 0.0));
                }
                let panel = D2D1_ROUNDED_RECT {
                    rect: self.actions_rect(),
                    radiusX: crate::theme::RADIUS_LG,
                    radiusY: crate::theme::RADIUS_LG,
                };
                self.rt.FillRoundedRectangle(&panel, &surface_brush);
                self.rt.DrawRoundedRectangle(&panel, &border_brush, 1.0, None);

                draw_text(
                    &self.rt,
                    &self.header_fmt,
                    "ACCIONES",
                    D2D_RECT_F {
                        left: panel.rect.left + crate::theme::SPACE_LG,
                        top: panel.rect.top + crate::theme::SPACE_MD,
                        right: panel.rect.right - crate::theme::SPACE_MD,
                        bottom: panel.rect.top + 36.0,
                    },
                    &muted_brush,
                    true,
                );

                let (row_h, step) = self.actions_row_metrics();
                let mut y = panel.rect.top + 42.0;
                for (i, action) in self.actions.iter().enumerate() {
                    if y + row_h > panel.rect.bottom {
                        break;
                    }
                    let rect = D2D_RECT_F {
                        left: panel.rect.left + crate::theme::SPACE_SM,
                        top: y,
                        right: panel.rect.right - crate::theme::SPACE_SM,
                        bottom: y + row_h,
                    };
                    let is_hovered = self.hovered == Some(HitTarget::Action(i));
                    let is_selected = i == self.action_selected;
                    if is_selected || is_hovered {
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: crate::theme::RADIUS_SM + 2.0,
                            radiusY: crate::theme::RADIUS_SM + 2.0,
                        };
                        self.rt.FillRoundedRectangle(&rr, &hover_brush);
                        if is_selected {
                            let inset = (row_h * 0.24).clamp(5.0, 10.0);
                            let bar = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: rect.left,
                                    top: rect.top + inset,
                                    right: rect.left + 3.0,
                                    bottom: rect.bottom - inset,
                                },
                                radiusX: 1.5,
                                radiusY: 1.5,
                            };
                            self.rt.FillRoundedRectangle(&bar, &accent_brush);
                        }
                    }
                    let action_glyph = match action.as_str() {
                        "Abrir" | "Abrir enlace" => "\u{E8E5}",
                        "Abrir como administrador" => "\u{E7EF}",
                        "Fijar en Inicio y barra" => "\u{E718}",
                        "Desfijar de Inicio y barra" => "\u{E77A}",
                        "Abrir carpeta contenedora" => "\u{E8B7}",
                        "Copiar ruta" | "Copiar nombre" | "Copiar resultado" => "\u{E8C8}",
                        "Ejecutar comando" | "Ejecutar acción" => "\u{E768}",
                        "Abrir en el navegador" | "Buscar en el navegador" => "\u{E774}",
                        _ => "\u{E76C}",
                    };
                    draw_text(
                        &self.rt,
                        &self.icon_fmt,
                        action_glyph,
                        D2D_RECT_F {
                            left: rect.left + 8.0,
                            top: rect.top,
                            right: rect.left + 30.0,
                            bottom: rect.bottom,
                        },
                        &muted_brush,
                        false,
                    );
                    draw_text(
                        &self.rt,
                        &self.title_fmt,
                        action,
                        D2D_RECT_F {
                            left: rect.left + 34.0,
                            top: rect.top,
                            right: rect.right - crate::theme::SPACE_SM,
                            bottom: rect.bottom,
                        },
                        &fg_brush,
                        true,
                    );
                    y += step;
                }
                if offset_x > 0.1 {
                    self.rt.SetTransform(&Matrix3x2::identity());
                }
                self.rt.PopAxisAlignedClip();
            }

            // 4. Footer: user, status/hints, power buttons
            let footer_y = h - FOOTER_H;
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

            let av_cx = MARGIN + 14.0;
            let av_cy = footer_y + FOOTER_H * 0.5;
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: av_cx, y: av_cy },
                    radiusX: 14.0,
                    radiusY: 14.0,
                },
                &accent_brush,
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
                    left: av_cx - 14.0,
                    top: av_cy - 14.0,
                    right: av_cx + 14.0,
                    bottom: av_cy + 14.0,
                },
                &accent_fg_brush,
                false,
            );

            let user_right = if w < 620.0 { 136.0 } else { 170.0 };
            draw_text(
                &self.rt,
                &self.subtitle_fmt,
                &self.username,
                D2D_RECT_F {
                    left: MARGIN + 36.0,
                    top: footer_y + (FOOTER_H - 20.0) * 0.5,
                    right: user_right,
                    bottom: footer_y + (FOOTER_H - 20.0) * 0.5 + 20.0,
                },
                &fg_brush,
                true,
            );

            let center_text = if let Some(status) = &self.status {
                status.clone()
            } else if self.actions_open {
                "Enter ejecutar acción · Esc volver".to_string()
            } else {
                "↑↓ navegar · Alt+Enter admin · Tab acciones".to_string()
            };
            let center_brush = if self.status.is_some() {
                &accent_brush
            } else {
                &muted_brush
            };
            let center_left = user_right + 10.0;
            let center_right = w - MARGIN - 212.0 - crate::theme::SPACE_LG;
            if center_right > center_left + 32.0 {
                draw_text(
                    &self.rt,
                    &self.subtitle_fmt,
                    &center_text,
                    D2D_RECT_F {
                        left: center_left,
                        top: footer_y,
                        right: center_right,
                        bottom: h,
                    },
                    center_brush,
                    true,
                );
            }

            for (btn, r) in self.footer_buttons() {
                let is_hov = self.hovered == Some(HitTarget::Footer(btn));
                if is_hov {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: crate::theme::RADIUS_SM + 2.0,
                        radiusY: crate::theme::RADIUS_SM + 2.0,
                    };
                    let b = if btn.destructive() {
                        &danger_brush
                    } else {
                        &hover_brush
                    };
                    self.rt.FillRoundedRectangle(&rr, b);
                }
                draw_text(&self.rt, &self.icon_fmt, btn.glyph(), r, &fg_brush, false);
            }

            // Bottom-right diagonal resize grip (drawn over footer surface for >= 3:1 contrast)
            let grip_hot = self.resizing == Some(ResizeEdge::BottomRight)
                || self.hovered_resize == Some(ResizeEdge::BottomRight);
            let grip_col = resize_grip_color(self.dark, grip_hot);
            if let Ok(grip_brush) = self.rt.CreateSolidColorBrush(&grip_col, None) {
                for i in 0..3 {
                    let d = 5.0 + i as f32 * 4.0;
                    self.rt.DrawLine(
                        D2D_POINT_2F {
                            x: w - d - 3.0,
                            y: h - 4.0,
                        },
                        D2D_POINT_2F {
                            x: w - 4.0,
                            y: h - d - 3.0,
                        },
                        &grip_brush,
                        1.3,
                        None,
                    );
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

unsafe fn force_foreground(hwnd: HWND) {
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
    let _ = SetFocus(hwnd);
    if attached {
        let _ = AttachThreadInput(cur_thread, fg_thread, false);
    }
    // If Windows' foreground lock still denied focus (e.g. opened from a NOACTIVATE
    // taskbar or over an elevated window), a synthetic Alt tap unlocks foreground
    // activation cleanly and our LL hook ignores LLKHF_INJECTED events.
    if GetForegroundWindow() != hwnd {
        let unlock = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        ..Default::default()
                    },
                },
            },
            // Mask Alt with unassigned 0xE8 so releasing it never hits the previous app's menu bar
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(0xE8),
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(0xE8),
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
        ];
        SendInput(&unlock, size_of::<INPUT>() as i32);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
    }
}

unsafe extern "system" fn start_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE),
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
                // If Windows "Activate a window by hovering over it" (ActiveWindowTracking) is ON,
                // moving the mouse off the Command Palette fires WA_INACTIVE with no click and no
                // task-switch shortcut. Ignore that hover-only deactivation so it stays open until
                // the user clicks outside, presses Esc/Win/Alt+Tab, or launches an item.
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
                    let fg_is_other_click = btn_down || switcher_down;
                    if !fg_is_other_click {
                        return LRESULT(0);
                    }
                }
                let mut had_capture = false;
                let should_hide = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.opening || st.programmatic_hide {
                                return false;
                            }
                            had_capture = st.dragging || st.resizing.is_some();
                            st.finish_resize_or_drag();
                            st.anim_running = false;
                            return true;
                        }
                    }
                    false
                });
                if !should_hide {
                    return LRESULT(0);
                }
                if had_capture {
                    let _ = ReleaseCapture();
                }
                hide_start_window(hwnd, true);
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let mut cur_id: Option<PCWSTR> = None;
            START_STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        if st.dragging {
                            cur_id = Some(IDC_SIZEALL);
                        } else if let Some(edge) = st.resizing {
                            cur_id = Some(edge.cursor_id());
                        } else {
                            let mut pt = POINT::default();
                            if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                                let sc = st.scale();
                                if let Some(edge) = hit_test_resize_edge(
                                    pt.x as f32 / sc,
                                    pt.y as f32 / sc,
                                    st.dip_w,
                                    st.dip_h,
                                ) {
                                    cur_id = Some(edge.cursor_id());
                                }
                            }
                        }
                    }
                }
            });
            if let Some(cid) = cur_id {
                let _ = SetCursor(LoadCursorW(None, cid).unwrap_or_default());
                return LRESULT(1);
            }
            let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
            return LRESULT(1);
        }
        WM_ICONS_READY => {
            START_STATE.with(|cell| {
                if let Ok(b) = cell.try_borrow() {
                    if let Some(st) = b.as_ref() {
                        unsafe {
                            if IsWindowVisible(st.hwnd).as_bool() {
                                st.request_paint();
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_APPS_READY => {
            if let Ok(mut g) = PENDING_APPS.lock() {
                if let Some((apps, pinned_cnt)) = g.take() {
                    let mut missing = Vec::new();
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.all_apps = apps;
                                st.pinned_count = pinned_cnt;
                                missing = st
                                    .all_apps
                                    .iter()
                                    .filter(|a| !st.bitmaps.contains_key(&a.path))
                                    .map(|a| a.path.clone())
                                    .collect();
                                st.rebuild_items();
                                st.request_paint();
                            }
                        }
                    });
                    if !missing.is_empty() {
                        spawn_icon_warmer(hwnd, missing);
                    }
                    sync_auto_height_if_visible(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_FILES_READY => {
            if let Ok(mut g) = PENDING_FILES.lock() {
                if let Some(files) = g.take() {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.files = files;
                                if !st.query.trim().is_empty() {
                                    st.rebuild_items();
                                    st.request_paint();
                                }
                            }
                        }
                    });
                    sync_auto_height_if_visible(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_START_ANIM {
                struct StartAnimStep {
                    tx: i32,
                    cy: i32,
                    pw: i32,
                    ph: i32,
                    pos_changed: bool,
                    size_changed: bool,
                    need_paint: bool,
                    stop: bool,
                }
                // Invariant 1 (AGENTS.md): extract params, drop borrow, then Win32
                let mut pending: Option<StartAnimStep> = None;
                START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let dt = st.last_anim_tick.elapsed().as_secs_f32().clamp(0.001, 0.05);
                            st.last_anim_tick = Instant::now();

                            let mut still_running = false;
                            let mut need_paint = false;

                            // 1. Entrance slide (250 ms ease_out_cubic)
                            let mut cur_y = st.target_y;
                            let mut pos_changed = false;
                            if st.slide_px > 0 {
                                let t = (st.anim_start.elapsed().as_secs_f32() / 0.250)
                                    .clamp(0.0, 1.0);
                                let eased = anim::ease_out_cubic(t);
                                cur_y = st.target_y
                                    + ((1.0 - eased) * st.slide_px as f32).round() as i32;
                                pos_changed = true;
                                if t < 1.0 {
                                    still_running = true;
                                } else {
                                    st.slide_px = 0;
                                    cur_y = st.target_y;
                                }
                            }

                            // 2. Smooth sliding row selection highlight
                            if let Some(ty) = st.selected_row_target_y() {
                                let mut sy = st.sel_anim_y.unwrap_or(ty);
                                let prev = sy;
                                let moving = anim::step_toward(&mut sy, ty, 14.0, dt, 0.35);
                                st.sel_anim_y = Some(sy);
                                if (sy - prev).abs() > 0.001 {
                                    need_paint = true;
                                }
                                if moving {
                                    still_running = true;
                                }
                            } else {
                                st.sel_anim_y = None;
                            }

                            // 3. Smooth lateral Actions panel slide
                            let target_aw = if st.actions_open && !st.actions.is_empty() {
                                st.action_panel_width() + crate::theme::SPACE_MD
                            } else {
                                0.0
                            };
                            if (st.actions_anim_w - target_aw).abs() > 0.001 {
                                let prev = st.actions_anim_w;
                                let moving = anim::step_toward(
                                    &mut st.actions_anim_w,
                                    target_aw,
                                    13.0,
                                    dt,
                                    0.5,
                                );
                                if (st.actions_anim_w - prev).abs() > 0.001 {
                                    need_paint = true;
                                }
                                if moving {
                                    still_running = true;
                                }
                            }

                            // 4. Smooth auto-height resize
                            let mut size_changed = false;
                            if st.resizing.is_none() && (st.dip_h - st.target_dip_h).abs() > 0.01 {
                                let prev = st.dip_h;
                                let moving = anim::step_toward(
                                    &mut st.dip_h,
                                    st.target_dip_h,
                                    13.0,
                                    dt,
                                    0.5,
                                );
                                let sc = st.scale();
                                let new_px_h = (st.dip_h * sc).round().max(1.0) as u32;
                                if new_px_h != st.px_h {
                                    st.px_h = new_px_h;
                                    let _ = st.rt.Resize(&D2D_SIZE_U {
                                        width: st.px_w,
                                        height: st.px_h,
                                    });
                                    st.clamp_scroll();
                                    size_changed = true;
                                    need_paint = true;
                                } else if (st.dip_h - prev).abs() > 0.001 {
                                    need_paint = true;
                                }
                                if moving {
                                    still_running = true;
                                }
                            }

                            if !still_running {
                                st.anim_running = false;
                            }
                            pending = Some(StartAnimStep {
                                tx: st.target_x,
                                cy: cur_y,
                                pw: st.px_w as i32,
                                ph: st.px_h as i32,
                                pos_changed,
                                size_changed,
                                need_paint,
                                stop: !still_running,
                            });
                        }
                    }
                });
                if let Some(step) = pending {
                    if step.size_changed {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            step.tx,
                            step.cy,
                            step.pw,
                            step.ph,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    } else if step.pos_changed {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            step.tx,
                            step.cy,
                            0,
                            0,
                            SWP_NOSIZE
                                | SWP_NOACTIVATE
                                | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                        );
                    }
                    if step.need_paint {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    if step.stop {
                        let _ = KillTimer(hwnd, TIMER_START_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_SIZE => {
            let nw = (lparam.0 & 0xFFFF) as u32;
            let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if nw > 0 && nh > 0 {
                START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let rt_sz = st.rt.GetPixelSize();
                            if st.px_w != nw
                                || st.px_h != nh
                                || rt_sz.width != nw
                                || rt_sz.height != nh
                            {
                                st.px_w = nw;
                                st.px_h = nh;
                                let _ = st.rt.Resize(&D2D_SIZE_U {
                                    width: nw,
                                    height: nh,
                                });
                            }
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let suggested = if lparam.0 != 0 {
                Some(*(lparam.0 as *const RECT))
            } else {
                None
            };
            let mut resize_dims: Option<(i32, i32, i32, i32)> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if new_dpi >= 96 {
                            let old_dpi = st.dpi.max(96.0);
                            st.dpi = new_dpi as f32;
                            if st.dragging {
                                let ratio = st.dpi / old_dpi;
                                st.drag_off_x = (st.drag_off_x as f32 * ratio).round() as i32;
                                st.drag_off_y = (st.drag_off_y as f32 * ratio).round() as i32;
                            }
                            let sc = st.scale();
                            let px_w = (st.dip_w * sc).round().max(1.0) as u32;
                            let px_h = (st.dip_h * sc).round().max(1.0) as u32;
                            st.px_w = px_w;
                            st.px_h = px_h;
                            st.rt.SetDpi(new_dpi as f32 * st.ui_scale, new_dpi as f32 * st.ui_scale);
                            let _ = st.rt.Resize(&D2D_SIZE_U {
                                width: px_w,
                                height: px_h,
                            });
                            if let Some(rc) = suggested {
                                if !st.anim_running && st.resizing.is_none() {
                                    st.target_x = rc.left;
                                    st.target_y = rc.top;
                                }
                            }
                            if st.resizing.is_some() {
                                // Rebase resize origin to new DPI so crossing a monitor DPI boundary never jumps size
                                st.resize_start_rect =
                                    (st.target_x, st.target_y, px_w as i32, px_h as i32);
                                let mut cur = POINT::default();
                                if GetCursorPos(&mut cur).is_ok() {
                                    st.resize_start_cur = (cur.x, cur.y);
                                }
                            }
                            st.clamp_scroll();
                            resize_dims = Some((st.target_x, st.target_y, px_w as i32, px_h as i32));
                        }
                    }
                }
            });
            if let Some((tx, ty, pw, ph)) = resize_dims {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    tx,
                    ty,
                    pw,
                    ph,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            // Invariant 1 (AGENTS.md): SetWindowPos only after dropping the borrow
            let mut pending_move: Option<(i32, i32)> = None;
            let mut pending_resize: Option<(i32, i32, i32, i32)> = None;
            let mut began_drag = false;
            let mut need_release_capture = false;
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
                        let lbtn_down = (wparam.0 & 0x0001) != 0;
                        if !lbtn_down && (st.resizing.is_some() || st.dragging || st.drag_armed) {
                            let release = st.resizing.is_some() || st.dragging;
                            st.drag_armed = false;
                            if release {
                                st.finish_resize_or_drag();
                                need_release_capture = true;
                            }
                        }
                        if let Some(edge) = st.resizing {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            let sc = st.scale();
                            let dx = cur.x - st.resize_start_cur.0;
                            let dy = cur.y - st.resize_start_cur.1;
                            let (sx, sy, sw, sh) = st.resize_start_rect;
                            let mon = crate::taskbar_native::monitor_rect_at(
                                sx + sw / 2,
                                sy + sh / 2,
                            );
                            let min_w = (MIN_MENU_W * sc).round() as i32;
                            let min_h = (MIN_MENU_H * sc).round() as i32;
                            let margin_px = (24.0 * sc).round() as i32;
                            let max_w = ((mon.right - mon.left) - margin_px).max(min_w);
                            let max_h = ((mon.bottom - mon.top) - margin_px).max(min_h);
                            let raw_rect = compute_resized_rect(
                                edge,
                                st.resize_start_rect,
                                dx,
                                dy,
                                min_w,
                                min_h,
                                max_w,
                                max_h,
                            );
                            let (nx, ny, nw, nh) = clamp_resized_rect_to_monitor(
                                edge,
                                raw_rect,
                                min_w,
                                min_h,
                                (mon.left, mon.top, mon.right, mon.bottom),
                            );
                            if nx != st.target_x
                                || ny != st.target_y
                                || nw as u32 != st.px_w
                                || nh as u32 != st.px_h
                            {
                                st.resize_moved = true;
                                st.target_x = nx;
                                st.target_y = ny;
                                st.px_w = nw.max(1) as u32;
                                st.px_h = nh.max(1) as u32;
                                st.dip_w = nw as f32 / sc;
                                st.dip_h = nh as f32 / sc;
                                st.target_dip_h = st.dip_h;
                                st.preferred_dip_h = st.dip_h.max(MIN_MENU_H);
                                let _ = st.rt.Resize(&D2D_SIZE_U {
                                    width: st.px_w,
                                    height: st.px_h,
                                });
                                st.clamp_scroll();
                                pending_resize = Some((nx, ny, nw, nh));
                            }
                            return;
                        }
                        if st.drag_armed && !st.dragging {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            if (cur.x - st.drag_start_x).abs() > DRAG_THRESHOLD_PX
                                || (cur.y - st.drag_start_y).abs() > DRAG_THRESHOLD_PX
                            {
                                st.dragging = true;
                                st.anim_running = false;
                                st.slide_px = 0;
                                st.close_actions();
                                st.status = None;
                                began_drag = true;
                            }
                        }
                        if st.dragging {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                            let mon = crate::taskbar_native::monitor_rect_at(cur.x, cur.y);
                            let sc = st.scale();
                            let w_px = st.px_w as i32;
                            let h_px = st.px_h as i32;
                            let keep_px = (160.0 * sc).round() as i32;
                            let (nx, ny) = clamp_drag_position(
                                cur.x - st.drag_off_x,
                                cur.y - st.drag_off_y,
                                w_px,
                                h_px,
                                (mon.left, mon.top, mon.right, mon.bottom),
                                (vx, vx + vw),
                                keep_px,
                            );
                            st.target_x = nx;
                            st.target_y = ny;
                            pending_move = Some((nx, ny));
                        } else {
                            let sc = st.scale();
                            let dip_x = px / sc;
                            let dip_y = py / sc;
                            let next = st.hit_test(dip_x, dip_y);
                            let next_resize =
                                hit_test_resize_edge(dip_x, dip_y, st.dip_w, st.dip_h);
                            let resize_changed = next_resize != st.hovered_resize;
                            if resize_changed {
                                st.hovered_resize = next_resize;
                            }
                            if next != st.hovered {
                                st.hovered = next;
                                st.keyboard_nav = false;
                                if let Some(HitTarget::PaletteItem(idx) | HitTarget::PinItem(idx)) =
                                    next
                                {
                                    if st.selected_idx != idx {
                                        st.set_selected(idx);
                                        st.status = None;
                                    }
                                    if st.actions_open {
                                        st.refresh_actions();
                                    }
                                }
                                st.request_paint();
                            } else if resize_changed {
                                st.request_paint();
                            }
                        }
                    }
                }
            });
            if need_release_capture {
                let _ = ReleaseCapture();
                let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
            }
            if began_drag {
                let _ = SetCapture(hwnd);
                let _ = KillTimer(hwnd, TIMER_START_ANIM);
                let _ = SetCursor(LoadCursorW(None, IDC_SIZEALL).unwrap_or_default());
            }
            if let Some((nx, ny, nw, nh)) = pending_resize {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    nw,
                    nh,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                let _ = InvalidateRect(hwnd, None, false);
            } else if let Some((nx, ny)) = pending_move {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        if st.hovered.is_some() || st.hovered_resize.is_some() {
                            st.hovered = None;
                            st.hovered_resize = None;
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
                        if st.actions_open {
                            if !st.actions.is_empty() {
                                if delta < 0 {
                                    st.action_selected =
                                        (st.action_selected + 1).min(st.actions.len() - 1);
                                } else if delta > 0 {
                                    st.action_selected = st.action_selected.saturating_sub(1);
                                }
                                st.request_paint();
                            }
                            return;
                        }
                        let prev_scroll = st.scroll_row;
                        let max_row = st.rows.len().saturating_sub(1);
                        if delta < 0 && st.scroll_row < max_row {
                            st.scroll_row = (st.scroll_row + 3).min(max_row);
                        } else if delta > 0 && st.scroll_row > 0 {
                            st.scroll_row = st.scroll_row.saturating_sub(3);
                        }
                        st.clamp_scroll();
                        if st.scroll_row != prev_scroll {
                            st.sel_anim_y = st.selected_row_target_y();
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.finish_resize_or_drag();
                        st.pressed = None;
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            if GetForegroundWindow() != hwnd {
                force_foreground(hwnd);
            }
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut began_resize: Option<ResizeEdge> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let dip_x = px / sc;
                        let dip_y = py / sc;
                        // Outer 8 DIP edges / 16 DIP corners resize TinyStart smoothly
                        if let Some(edge) =
                            hit_test_resize_edge(dip_x, dip_y, st.dip_w, st.dip_h)
                        {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            let mut rc = RECT::default();
                            let start_rect = if GetWindowRect(hwnd, &mut rc).is_ok() {
                                (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
                            } else {
                                (st.target_x, st.target_y, st.px_w as i32, st.px_h as i32)
                            };
                            st.resizing = Some(edge);
                            st.resize_moved = false;
                            st.resize_start_cur = (cur.x, cur.y);
                            st.resize_start_rect = start_rect;
                            st.target_x = start_rect.0;
                            st.target_y = start_rect.1;
                            let had_actions = st.actions_open;
                            st.actions_open = false;
                            st.actions_anim_w = 0.0;
                            st.pressed = None;
                            st.drag_armed = false;
                            st.dragging = false;
                            st.anim_running = false;
                            if had_actions {
                                st.request_paint();
                            }
                            began_resize = Some(edge);
                            return;
                        }
                        st.pressed = st.hit_test(dip_x, dip_y);
                        // Arm drag from top chrome strip, search bar, search margins, or empty
                        // footer space once pointer moves > 4 px. Clicks <= 4 px in search bar
                        // preserve normal focus/cursor behavior without moving the window.
                        let in_search_band = (0.0..=SEARCH_TOP + SEARCH_H).contains(&dip_y);
                        let in_empty_footer =
                            st.pressed.is_none() && dip_y >= st.dip_h - FOOTER_H;
                        if in_search_band || in_empty_footer {
                            st.pressed = None;
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            let mut rc = RECT::default();
                            let (win_x, win_y) = if GetWindowRect(hwnd, &mut rc).is_ok() {
                                (rc.left, rc.top)
                            } else {
                                (st.target_x, st.target_y)
                            };
                            st.drag_start_x = cur.x;
                            st.drag_start_y = cur.y;
                            st.drag_off_x = cur.x - win_x;
                            st.drag_off_y = cur.y - win_y;
                            st.drag_armed = true;
                            st.dragging = false;
                        }
                    }
                }
            });
            if let Some(edge) = began_resize {
                let _ = SetCapture(hwnd);
                let _ = KillTimer(hwnd, TIMER_START_ANIM);
                let _ = SetCursor(LoadCursorW(None, edge.cursor_id()).unwrap_or_default());
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut footer_act: Option<FooterBtn> = None;
            let mut launch: Option<usize> = None;
            let mut run_action_idx: Option<usize> = None;
            let mut was_dragging_or_resizing = false;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let pressed = st.pressed.take();
                        st.drag_armed = false;
                        if st.resizing.is_some() || st.dragging {
                            st.finish_resize_or_drag();
                            was_dragging_or_resizing = true;
                        } else {
                            let dip_x = px / sc;
                            let dip_y = py / sc;
                            let in_search_box = (MARGIN..=st.dip_w - MARGIN).contains(&dip_x)
                                && (SEARCH_TOP..=SEARCH_TOP + SEARCH_H).contains(&dip_y);
                            if st.query_all_selected || in_search_box {
                                st.query_all_selected = false;
                                st.request_paint();
                            }
                            let released = st.hit_test(dip_x, dip_y);
                            if released.is_some() && pressed != released {
                                return;
                            }
                            match released {
                                Some(HitTarget::SectionHeader(row_idx)) => {
                                    st.status = None;
                                    st.toggle_section(row_idx);
                                }
                                Some(HitTarget::PaletteItem(idx)) => {
                                    st.set_selected(idx);
                                    st.status = None;
                                    launch = Some(idx);
                                }
                                Some(HitTarget::PinItem(idx)) => {
                                    st.set_selected(idx);
                                    st.toggle_pin_item(idx);
                                }
                                Some(HitTarget::Action(idx)) => {
                                    run_action_idx = Some(idx);
                                }
                                Some(HitTarget::Footer(btn)) => {
                                    st.status = None;
                                    footer_act = Some(btn);
                                }
                                None => {
                                    if st.actions_open {
                                        st.close_actions();
                                        st.status = None;
                                        st.request_paint();
                                    }
                                }
                            }
                        }
                    }
                }
            });
            if was_dragging_or_resizing {
                let _ = ReleaseCapture();
                let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
                return LRESULT(0);
            }
            if let Some(idx) = launch {
                let ctrl_down =
                    (wparam.0 & 0x0008) != 0 || GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
                let (should_close, op) = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.activate_item(idx, ctrl_down)
                        } else {
                            (false, DeferredStartOp::None)
                        }
                    } else {
                        (false, DeferredStartOp::None)
                    }
                });
                if should_close {
                    hide_start_window(hwnd, false);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            if let Some(st) = b.as_ref() {
                                st.request_paint();
                            }
                        }
                    });
                }
                execute_deferred_op(op);
            } else if let Some(act) = run_action_idx {
                let (should_close, op) = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.run_action(act)
                        } else {
                            (false, DeferredStartOp::None)
                        }
                    } else {
                        (false, DeferredStartOp::None)
                    }
                });
                if should_close {
                    hide_start_window(hwnd, false);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.close_actions();
                                st.request_paint();
                            }
                        }
                    });
                }
                execute_deferred_op(op);
            } else if let Some(btn) = footer_act {
                hide_start_window(hwnd, false);
                run_power_action(btn);
                return LRESULT(0);
            }
            sync_auto_height_if_visible(hwnd);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.actions_open {
                            st.close_actions();
                            st.request_paint();
                            return;
                        }
                        let sc = st.scale();
                        if let Some(HitTarget::PaletteItem(idx) | HitTarget::PinItem(idx)) =
                            st.hit_test(px / sc, py / sc)
                        {
                            st.set_selected(idx);
                            st.open_actions();
                            st.request_paint();
                        }
                    }
                }
            });
            sync_auto_height_if_visible(hwnd);
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            // For WM_SYSKEYDOWN (Alt held), only intercept Alt+Enter (run as admin); let Alt+F4 etc. pass to DefWindowProcW
            if msg == WM_SYSKEYDOWN && vk != VK_RETURN.0 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            // Ignore OS auto-repeat on confirmation/toggle keys so holding Enter/Ctrl+Enter/Tab/Esc
            // never bypasses Shutdown/Restart confirmation or accidentally fires UAC Admin launch.
            let is_repeat = (lparam.0 & (1 << 30)) != 0;
            if is_repeat && (vk == VK_RETURN.0 || vk == VK_TAB.0 || vk == VK_ESCAPE.0) {
                return LRESULT(0);
            }
            let mut close_now = false;
            let mut activate_selected = false;
            let mut activate_admin = false;
            let mut run_action: Option<usize> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if vk == VK_ESCAPE.0 {
                            if st.actions_open {
                                st.close_actions();
                                st.request_paint();
                            } else if !st.query.is_empty() || st.query_all_selected {
                                query_clear_all(&mut st.query, &mut st.query_all_selected);
                                st.rebuild_items();
                                st.request_paint();
                            } else {
                                close_now = true;
                            }
                        } else if st.actions_open && vk == VK_TAB.0 {
                            st.close_actions();
                            st.request_paint();
                        } else if vk == VK_TAB.0 {
                            st.open_actions();
                            st.request_paint();
                        } else if st.actions_open && vk == VK_DOWN.0 {
                            if !st.actions.is_empty() {
                                st.action_selected =
                                    (st.action_selected + 1).min(st.actions.len() - 1);
                                st.request_paint();
                            }
                        } else if st.actions_open && vk == VK_UP.0 {
                            st.action_selected = st.action_selected.saturating_sub(1);
                            st.request_paint();
                        } else if st.actions_open && (vk == VK_HOME.0 || vk == VK_PRIOR.0) {
                            st.action_selected = 0;
                            st.request_paint();
                        } else if st.actions_open && (vk == VK_END.0 || vk == VK_NEXT.0) {
                            if !st.actions.is_empty() {
                                st.action_selected = st.actions.len() - 1;
                                st.request_paint();
                            }
                        } else if st.actions_open && (vk == VK_RETURN.0) {
                            let ctrl_down = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
                            let alt_down = unsafe { GetAsyncKeyState(VK_MENU.0 as i32) < 0 };
                            if ctrl_down || alt_down {
                                if let Some(admin_idx) = st
                                    .actions
                                    .iter()
                                    .position(|a| a == "Abrir como administrador")
                                {
                                    run_action = Some(admin_idx);
                                } else {
                                    run_action = Some(st.action_selected);
                                }
                            } else {
                                run_action = Some(st.action_selected);
                            }
                        } else if vk == VK_RETURN.0 {
                            let ctrl_down = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
                            if ctrl_down {
                                st.open_actions();
                                st.request_paint();
                            } else if !st.items.is_empty() {
                                activate_selected = true;
                                activate_admin = false;
                                // Ctrl detection above already handled actions; Alt+Enter = admin
                                let alt_down = unsafe { GetAsyncKeyState(VK_MENU.0 as i32) < 0 };
                                if alt_down {
                                    activate_admin = true;
                                }
                            }
                        } else if vk == VK_BACK.0 {
                            st.status = None;
                            if st.actions_open {
                                st.close_actions();
                                st.request_paint();
                            } else {
                                let ctrl_down =
                                    unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
                                if query_backspace(
                                    &mut st.query,
                                    &mut st.query_all_selected,
                                    ctrl_down,
                                ) {
                                    st.rebuild_items();
                                    st.request_paint();
                                }
                            }
                        } else if vk == VK_DELETE.0 {
                            if !st.actions_open
                                && query_delete(&mut st.query, &mut st.query_all_selected)
                            {
                                st.status = None;
                                st.rebuild_items();
                                st.request_paint();
                            }
                        } else if vk == 0x41 && unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 }
                        {
                            // Ctrl+A: select all text in the search box
                            if !st.actions_open
                                && query_select_all(&st.query, &mut st.query_all_selected)
                            {
                                st.request_paint();
                            }
                        } else if vk == 0x56 && unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 }
                        {
                            // Ctrl+V: paste clipboard text into search bar (replaces if all selected)
                            if !st.actions_open {
                                if let Some(clip) = read_from_clipboard() {
                                    st.status = None;
                                    if query_paste(
                                        &mut st.query,
                                        &mut st.query_all_selected,
                                        &clip,
                                        120,
                                    ) {
                                        st.rebuild_items();
                                        st.request_paint();
                                    }
                                }
                            }
                        } else if vk == 0x55 && unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 }
                        {
                            // Ctrl+U: clear search bar
                            if !st.actions_open
                                && query_clear_all(&mut st.query, &mut st.query_all_selected)
                            {
                                st.status = None;
                                st.rebuild_items();
                                st.request_paint();
                            }
                        } else if vk == VK_LEFT.0 || vk == VK_RIGHT.0 {
                            if !st.actions_open && st.query_all_selected {
                                st.query_all_selected = false;
                                st.request_paint();
                            }
                        } else if vk == VK_DOWN.0 {
                            st.move_selection(1);
                            st.request_paint();
                        } else if vk == VK_UP.0 {
                            st.move_selection(-1);
                            st.request_paint();
                        } else if vk == VK_NEXT.0 {
                            let step = ((st.list_height() / ROW_H).floor() as i32 - 1).max(1);
                            st.move_selection(step);
                            st.request_paint();
                        } else if vk == VK_PRIOR.0 {
                            let step = ((st.list_height() / ROW_H).floor() as i32 - 1).max(1);
                            st.move_selection(-step);
                            st.request_paint();
                        } else if vk == VK_HOME.0 {
                            st.move_selection(-(st.items.len() as i32));
                            st.request_paint();
                        } else if vk == VK_END.0 {
                            st.move_selection(st.items.len() as i32);
                            st.request_paint();
                        }
                    }
                }
            });
            if activate_selected {
                activate_admin = activate_admin && {
                    // Only apps support admin launch; others ignore the flag
                    START_STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            b.as_ref()
                                .and_then(|st| st.items.get(st.selected_idx))
                                .map(|it| matches!(it.kind, ItemKind::App(_)))
                                .unwrap_or(false)
                        } else {
                            false
                        }
                    })
                };
                let (should_close, op) = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let idx = st.selected_idx;
                            st.activate_item(idx, activate_admin)
                        } else {
                            (false, DeferredStartOp::None)
                        }
                    } else {
                        (false, DeferredStartOp::None)
                    }
                });
                if should_close {
                    hide_start_window(hwnd, false);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            if let Some(st) = b.as_ref() {
                                st.request_paint();
                            }
                        }
                    });
                }
                execute_deferred_op(op);
            } else if let Some(act) = run_action {
                let (should_close, op) = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.run_action(act)
                        } else {
                            (false, DeferredStartOp::None)
                        }
                    } else {
                        (false, DeferredStartOp::None)
                    }
                });
                if should_close {
                    hide_start_window(hwnd, false);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.close_actions();
                                st.request_paint();
                            }
                        }
                    });
                }
                execute_deferred_op(op);
            } else if close_now {
                hide_start_window(hwnd, false);
                return LRESULT(0);
            }
            sync_auto_height_if_visible(hwnd);
            return LRESULT(0);
        }
        WM_SYSCHAR => {
            // Swallow Alt+Enter system char so DefWindowProcW never plays the Windows error beep
            if wparam.0 == VK_RETURN.0 as usize {
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            let ch_u32 = wparam.0 as u32;
            if let Some(c) = char::from_u32(ch_u32) {
                if !c.is_control() {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                if !st.actions_open
                                    && query_push_char(
                                        &mut st.query,
                                        &mut st.query_all_selected,
                                        c,
                                        120,
                                    )
                                {
                                    st.status = None;
                                    st.rebuild_items();
                                    st.request_paint();
                                }
                            }
                        }
                    });
                    sync_auto_height_if_visible(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            hide_start_window(hwnd, true);
            return LRESULT(0);
        }
        WM_DESTROY => {
            uninstall_start_mouse_hook();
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
    palette_position: PalettePosition,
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

        let (init_dip_w, init_dip_h) = load_palette_size().unwrap_or((MENU_W, MENU_H));
        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let scale = dpi / 96.0;
        let px_w = (init_dip_w * scale).round() as u32;
        let px_h = (init_dip_h * scale).round() as u32;

        backdrop::apply_backdrop(hwnd, material, BarMode::Floating, dark, glass_opacity);

        let fail = |hwnd: HWND| {
            let _ = DestroyWindow(hwnd);
        };

        let Ok(d2d): windows::core::Result<ID2D1Factory> =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
        else {
            fail(hwnd);
            return;
        };
        let Ok(dwrite): windows::core::Result<IDWriteFactory> =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
        else {
            fail(hwnd);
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
            fail(hwnd);
            return;
        };
        rt.SetDpi(dpi, dpi);
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        macro_rules! text_fmt {
            ($font:expr, $weight:expr, $size:expr, $align:expr, $para:expr, $wrap:expr) => {
                match dwrite.CreateTextFormat(
                    $font,
                    None,
                    $weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    $size,
                    w!(""),
                ) {
                    Ok(f) => {
                        let _ = f.SetTextAlignment($align);
                        let _ = f.SetParagraphAlignment($para);
                        let _ = f.SetWordWrapping($wrap);
                        f
                    }
                    Err(_) => {
                        fail(hwnd);
                        return;
                    }
                }
            };
        }

        let header_fmt = text_fmt!(
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            11.5,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP
        );
        crate::theme::apply_ellipsis_trimming(&dwrite, &header_fmt);
        let search_fmt = text_fmt!(
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_NORMAL,
            15.5,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP
        );
        crate::theme::apply_ellipsis_trimming(&dwrite, &search_fmt);
        let title_fmt = text_fmt!(
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            13.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP
        );
        crate::theme::apply_ellipsis_trimming(&dwrite, &title_fmt);
        let subtitle_fmt = text_fmt!(
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_NORMAL,
            11.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP
        );
        crate::theme::apply_ellipsis_trimming(&dwrite, &subtitle_fmt);
        let icon_fmt = text_fmt!(
            w!("Segoe Fluent Icons"),
            DWRITE_FONT_WEIGHT_NORMAL,
            15.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP
        );
        let avatar_fmt = text_fmt!(
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_MEDIUM,
            12.5,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP
        );

        let (all_apps, pinned_count) = pinned_seed_entries(pinned);
        let warmup_paths: Vec<String> = all_apps.iter().map(|a| a.path.clone()).collect();
        let usage = load_usage();
        let username = std::env::var("USERNAME").unwrap_or_else(|_| "Usuario".to_string());

        START_STATE.with(|cell| {
            *cell.borrow_mut() = Some(StartMenuState {
                hwnd,
                dpi,
                ui_scale: 1.0,
                dip_w: init_dip_w,
                dip_h: init_dip_h,
                preferred_dip_h: init_dip_h,
                px_w,
                px_h,
                material,
                accent,
                glass_opacity,
                dark,
                d2d,
                _dwrite: dwrite,
                rt,
                header_fmt,
                search_fmt,
                title_fmt,
                subtitle_fmt,
                icon_fmt,
                avatar_fmt,
                all_apps,
                files: Vec::new(),
                pinned: pinned.to_vec(),
                pinned_count,
                usage,
                collapsed_sections: load_collapsed_sections(),
                sections: Config::load().palette_sections,
                items: Vec::new(),
                rows: Vec::new(),
                selected_idx: 0,
                query: String::new(),
                query_all_selected: false,
                scroll_row: 0,
                keyboard_nav: false,
                status: None,
                hovered: None,
                pressed: None,
                tracking_mouse: false,
                username,
                bitmaps: HashMap::new(),
                actions_open: false,
                actions: Vec::new(),
                action_selected: 0,
                actions_anim_w: 0.0,
                sel_anim_y: None,
                target_dip_h: init_dip_h,
                anim_start: Instant::now(),
                last_anim_tick: Instant::now(),
                anim_running: false,
                target_x: 0,
                target_y: 0,
                slide_px: 14,
                palette_position,
                custom_pos: load_palette_pos(),
                drag_armed: false,
                drag_start_x: 0,
                drag_start_y: 0,
                dragging: false,
                drag_off_x: 0,
                drag_off_y: 0,
                resizing: None,
                hovered_resize: None,
                resize_moved: false,
                resize_start_cur: (0, 0),
                resize_start_rect: (0, 0, px_w as i32, px_h as i32),
                opening: false,
                programmatic_hide: false,
                last_deactivated: None,
            });
        });
        if !warmup_paths.is_empty() {
            spawn_icon_warmer(hwnd, warmup_paths);
        }
        spawn_apps_scan(hwnd, pinned.to_vec());
        spawn_files_scan(hwnd);
    }
}

pub fn hide() {
    let mut hide_hwnd: Option<HWND> = None;
    let mut had_capture = false;
    START_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                had_capture = st.dragging || st.resizing.is_some();
                st.finish_resize_or_drag();
                st.anim_running = false;
                unsafe {
                    let _ = KillTimer(st.hwnd, TIMER_START_ANIM);
                    if IsWindowVisible(st.hwnd).as_bool() {
                        hide_hwnd = Some(st.hwnd);
                    }
                }
            }
        }
    });
    if had_capture {
        unsafe {
            let _ = ReleaseCapture();
        }
    }
    if let Some(h) = hide_hwnd {
        unsafe {
            hide_start_window(h, false);
        }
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

pub fn sync_sections(sections: PaletteSectionsConfig) {
    let mut visible_hwnd: Option<HWND> = None;
    START_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                if st.sections != sections {
                    st.sections = sections;
                    st.rebuild_items();
                    st.clamp_scroll();
                    st.request_paint();
                    if unsafe { IsWindowVisible(st.hwnd).as_bool() } {
                        visible_hwnd = Some(st.hwnd);
                    }
                }
            }
        }
    });
    if let Some(hwnd) = visible_hwnd {
        unsafe {
            sync_auto_height_if_visible(hwnd);
        }
    }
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

#[allow(clippy::too_many_arguments)]
pub fn toggle(
    anchor_center_x: i32,
    bar_top_y: i32,
    _bar_height_dip: i32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    pinned: &[PinnedApp],
    palette_position: PalettePosition,
) {
    ensure_initialized(
        material,
        accent,
        glass_opacity,
        dark,
        pinned,
        palette_position,
    );

    let mut hide_hwnd: Option<HWND> = None;
    let show_params: Option<(HWND, i32, i32, i32, i32)> = START_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                st.last_deactivated = None;
                hide_hwnd = Some(st.hwnd);
                return None;
            }
            if st
                .last_deactivated
                .take()
                .is_some_and(|t| t.elapsed().as_millis() < 300)
            {
                return None;
            }

            let dpi = crate::taskbar_native::monitor_dpi_at(anchor_center_x, bar_top_y);
            // Independent overlay: scale comes from DPI only, never from bar height
            let ui_scale = 1.0_f32;
            let scale = (dpi / 96.0) * ui_scale;
            let pt = POINT {
                x: anchor_center_x,
                y: bar_top_y,
            };
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let (mx, my, mw, mh) =
                if !mon.0.is_null() && GetMonitorInfoW(mon, &mut mi).as_bool() {
                    (
                        mi.rcMonitor.left,
                        mi.rcMonitor.top,
                        mi.rcMonitor.right - mi.rcMonitor.left,
                        mi.rcMonitor.bottom - mi.rcMonitor.top,
                    )
                } else {
                    (
                        0,
                        0,
                        GetSystemMetrics(SM_CXSCREEN),
                        GetSystemMetrics(SM_CYSCREEN),
                    )
                };
            let theme_changed =
                st.material != material || st.dark != dark || st.glass_opacity != glass_opacity;
            st.material = material;
            st.accent = accent;
            st.glass_opacity = glass_opacity;
            st.dark = dark;
            if theme_changed {
                backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);
            }

            st.query.clear();
            st.query_all_selected = false;
            st.hovered = None;
            st.pressed = None;
            st.tracking_mouse = false;
            st.drag_armed = false;
            st.resizing = None;
            st.keyboard_nav = false;
            st.status = None;
            st.actions_open = false;
            st.actions_anim_w = 0.0;
            if !pinned_list_equal(&st.pinned, pinned) {
                st.pinned = pinned.to_vec();
                spawn_apps_scan(st.hwnd, pinned.to_vec());
            }
            st.rebuild_items();

            // Clamp saved DIP width to target monitor and auto-fit height to visible sections
            let max_dip_w = (mw as f32 / scale - 24.0).max(MIN_MENU_W);
            let max_dip_h = (mh as f32 / scale - 24.0).max(MIN_MENU_H);
            st.dip_w = st.dip_w.clamp(MIN_MENU_W, max_dip_w);
            st.preferred_dip_h = st.preferred_dip_h.clamp(MIN_MENU_H, max_dip_h);
            st.dip_h = st.compute_auto_dip_h(max_dip_h);
            st.target_dip_h = st.dip_h;
            let px_w = (st.dip_w * scale).round() as i32;
            let px_h = (st.dip_h * scale).round() as i32;
            let new_px_w = px_w.max(1) as u32;
            let new_px_h = px_h.max(1) as u32;
            let dpi_changed =
                (st.dpi - dpi).abs() > 0.1 || (st.ui_scale - ui_scale).abs() > 0.01;
            let size_changed = dpi_changed || st.px_w != new_px_w || st.px_h != new_px_h;
            st.dpi = dpi;
            st.ui_scale = ui_scale;
            st.px_w = new_px_w;
            st.px_h = new_px_h;
            if dpi_changed {
                st.rt.SetDpi(dpi * ui_scale, dpi * ui_scale);
            }
            if size_changed {
                let _ = st.rt.Resize(&D2D_SIZE_U {
                    width: st.px_w,
                    height: st.px_h,
                });
            }

            // Independent centered overlay (Command Palette style), NOT anchored
            // to the bar: the anchor point only selects which monitor to center on.
            let anim_on = crate::system_info::animations_enabled();
            let slide_px = if anim_on {
                (26.0 * scale).round() as i32
            } else {
                0
            };
            if st.palette_position != palette_position {
                // Mode changed in Settings: forget the dragged spot
                st.custom_pos = None;
                clear_palette_pos();
            }
            st.palette_position = palette_position;
            st.dragging = false;

            let lift = (24.0 * scale).round() as i32;
            let margin = (36.0 * scale).round() as i32;
            let (x, y) = if let Some((cx0, cy0)) = st.custom_pos {
                // Where the user last dropped the palette (clamped to monitor/virtual screen)
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let saved_mon = crate::taskbar_native::monitor_rect_at(cx0 + px_w / 2, cy0 + px_h / 2);
                let keep_px = (160.0 * scale).round() as i32;
                clamp_drag_position(
                    cx0,
                    cy0,
                    px_w,
                    px_h,
                    (saved_mon.left, saved_mon.top, saved_mon.right, saved_mon.bottom),
                    (vx, vx + vw),
                    keep_px,
                )
            } else {
                let cx_center = mx + (mw - px_w) / 2;
                let cy_pos = (my + (mh - px_h) / 2 - lift).clamp(
                    my + 10,
                    (my + mh - px_h - 10).max(my + 10),
                );
                match palette_position {
                    PalettePosition::Centered => (cx_center, cy_pos),
                    PalettePosition::TopCenter => (
                        cx_center,
                        (my + margin).clamp(my + 10, (my + mh - px_h - 10).max(my + 10)),
                    ),
                    PalettePosition::BottomCenter => (
                        cx_center,
                        (my + mh - px_h - margin)
                            .clamp(my + 10, (my + mh - px_h - 10).max(my + 10)),
                    ),
                }
            };

            st.target_x = x;
            st.target_y = y;
            st.slide_px = slide_px;
            st.anim_start = Instant::now();
            st.last_anim_tick = Instant::now();
            st.sel_anim_y = st.selected_row_target_y();
            st.opening = true;
            st.anim_running = slide_px > 0;

            Some((st.hwnd, x, y + slide_px, px_w, px_h))
        }
    });

    if let Some(hwnd) = hide_hwnd {
        unsafe {
            hide_start_window(hwnd, false);
        }
        return;
    }

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            force_foreground(hwnd);
            install_start_mouse_hook(hwnd);
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.opening = false;
                    }
                }
            });
            if crate::system_info::animations_enabled() {
                SetTimer(hwnd, TIMER_START_ANIM, 16, None);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// Turns a raw `.lnk` path into a clean, user-friendly subtitle (parent folder or generic label).
/// Uses `Path::components()` so Unicode case folding can never misalign byte indices.
fn clean_shortcut_subtitle(path: &str) -> String {
    let parts: Vec<String> = Path::new(path)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => os.to_str().map(str::to_string),
            _ => None,
        })
        .collect();
    for i in 0..parts.len() {
        if parts[i].eq_ignore_ascii_case("Start Menu")
            && parts
                .get(i + 1)
                .is_some_and(|p| p.eq_ignore_ascii_case("Programs"))
        {
            // Needs both a subfolder at i+2 AND a shortcut/file after it (i+3)
            if i + 3 < parts.len() {
                let folder = parts[i + 2].trim();
                if !folder.is_empty() {
                    return format!("Aplicación · {folder}");
                }
            }
            break;
        }
    }
    "Aplicación de escritorio".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_shortcut_subtitle() {
        assert_eq!(
            clean_shortcut_subtitle(
                r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\AMD Bug Report Tool\AMD Bug Report Tool.lnk"
            ),
            "Aplicación · AMD Bug Report Tool"
        );
        assert_eq!(
            clean_shortcut_subtitle(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Brave.lnk"),
            "Aplicación de escritorio"
        );
        assert_eq!(
            clean_shortcut_subtitle(r"C:\Custom\App.exe"),
            "Aplicación de escritorio"
        );
        // Unicode letters whose .to_lowercase() expands UTF-8 byte length (e.g. 'İ' -> "i\u{307}")
        // must never panic or misalign folder slicing.
        assert_eq!(
            clean_shortcut_subtitle(
                r"C:\Users\İstanbul_José\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Herramientas Ñ\MiApp.lnk"
            ),
            "Aplicación · Herramientas Ñ"
        );
    }

    #[test]
    fn test_eval_math_percent_sugar() {
        assert_eq!(eval_math_expr("19% de 250").as_deref(), Some("47.5"));
        assert_eq!(eval_math_expr("250 + 19%").as_deref(), Some("297.5"));
        assert_eq!(eval_math_expr("200 - 10%").as_deref(), Some("180"));
    }

    #[test]
    fn test_parse_direct_uri() {
        assert_eq!(parse_direct_uri("github.com").as_deref(), Some("https://github.com"));
        assert_eq!(parse_direct_uri("https://openai.com").as_deref(), Some("https://openai.com"));
        assert_eq!(parse_direct_uri("localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(parse_direct_uri("ms-settings:display").as_deref(), Some("ms-settings:display"));
        assert_eq!(parse_direct_uri("como hacer arroz"), None);
        assert_eq!(parse_direct_uri("notepad"), None);
    }

    #[test]
    fn test_match_quick_actions() {
        let vol = match_quick_actions("vol 65");
        assert_eq!(vol.len(), 1);
        assert!(vol[0].0 == QuickActionKind::SetVolume(65));

        let dl = match_quick_actions("descargas");
        assert!(!dl.is_empty());

        let mute = match_quick_actions("silenciar");
        assert!(mute.iter().any(|x| x.0 == QuickActionKind::ToggleMute));
    }

    #[test]
    fn test_eval_math_expr() {
        assert_eq!(eval_math_expr("2 + 3 * 4").as_deref(), Some("14"));
        assert_eq!(eval_math_expr("(2 + 3) * 4").as_deref(), Some("20"));
        assert_eq!(eval_math_expr("250 * 1.19").as_deref(), Some("297.5"));
        assert_eq!(eval_math_expr("-10 + 25").as_deref(), Some("15"));
        assert_eq!(eval_math_expr("10 / 0"), None);
        assert_eq!(eval_math_expr("notepad"), None);
        assert_eq!(eval_math_expr("42"), None);
    }

    #[test]
    fn test_match_quick_command() {
        assert!(match_quick_command("config") == Some(FooterBtn::Settings));
        assert!(match_quick_command("Configuración") == Some(FooterBtn::Settings));
        assert!(match_quick_command("TinyBar") == Some(FooterBtn::Settings));
        assert!(match_quick_command("apariencia") == Some(FooterBtn::Settings));
        assert!(match_quick_command("reiniciar") == Some(FooterBtn::Restart));
        assert!(match_quick_command("apagar") == Some(FooterBtn::Shutdown));
        assert!(match_quick_command("chrome").is_none());
    }

    #[test]
    fn test_diacritics_and_acronyms() {
        assert_eq!(fold_diacritics("Configuración"), "configuracion");
        assert_eq!(fold_diacritics("Árbol Ñandú"), "arbol nandu");
        assert_eq!(word_initials(&fold_diacritics("Visual Studio Code")), "vsc");
        assert_eq!(word_initials(&fold_diacritics("Windows Terminal")), "wt");
    }

    #[test]
    fn test_collapsed_sections_roundtrip() {
        let mut set = HashSet::new();
        set.insert("Recientes".to_string());
        set.insert("Aplicaciones".to_string());
        set.insert("Inteligencia artificial".to_string());
        let text = serialize_collapsed_sections(&set);
        let parsed = parse_collapsed_sections(&text);
        assert_eq!(parsed, set);
        assert!(parse_collapsed_sections("  \n\n").is_empty());
    }

    #[test]
    fn test_resize_edge_hit_test_and_rect_math() {
        assert_eq!(hit_test_resize_edge(2.0, 2.0, 760.0, 560.0), Some(ResizeEdge::TopLeft));
        assert_eq!(hit_test_resize_edge(755.0, 4.0, 760.0, 560.0), Some(ResizeEdge::TopRight));
        assert_eq!(hit_test_resize_edge(3.0, 555.0, 760.0, 560.0), Some(ResizeEdge::BottomLeft));
        assert_eq!(hit_test_resize_edge(758.0, 558.0, 760.0, 560.0), Some(ResizeEdge::BottomRight));
        assert_eq!(hit_test_resize_edge(3.0, 280.0, 760.0, 560.0), Some(ResizeEdge::Left));
        assert_eq!(hit_test_resize_edge(756.0, 280.0, 760.0, 560.0), Some(ResizeEdge::Right));
        assert_eq!(hit_test_resize_edge(380.0, 3.0, 760.0, 560.0), Some(ResizeEdge::Top));
        assert_eq!(hit_test_resize_edge(380.0, 556.0, 760.0, 560.0), Some(ResizeEdge::Bottom));
        assert_eq!(hit_test_resize_edge(380.0, 280.0, 760.0, 560.0), None);

        // Pulling left edge right by 100px shrinks width by 100 while keeping right edge locked at 900
        let (x, y, w, h) = compute_resized_rect(
            ResizeEdge::Left,
            (100, 100, 800, 600),
            100,
            0,
            540,
            380,
            1600,
            900,
        );
        assert_eq!((x, y, w, h), (200, 100, 700, 600));
        assert_eq!(x + w, 900);

        // Pulling top-left past min_w / min_h clamps cleanly without moving bottom-right anchor
        let (x2, y2, w2, h2) = compute_resized_rect(
            ResizeEdge::TopLeft,
            (100, 100, 600, 420),
            300,
            300,
            540,
            380,
            1600,
            900,
        );
        assert_eq!((x2, y2, w2, h2), (160, 140, 540, 380));
        assert_eq!(x2 + w2, 700);
        assert_eq!(y2 + h2, 520);
    }

    #[test]
    fn test_exe_stem_and_uwp_keyword_matching() {
        let bloc_lnk = StartEntry {
            name: "Bloc de notas".to_string(),
            name_lower: fold_diacritics("Bloc de notas"),
            keywords_lower: extract_app_keywords(
                r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Accessories\Bloc de notas.lnk",
                Some(r"C:\Windows\System32\notepad.exe"),
            ),
            path: r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Accessories\Bloc de notas.lnk".to_string(),
            is_uwp: false,
            is_pinned: false,
        };
        let bloc_uwp = StartEntry {
            name: "Bloc de notas UWP".to_string(),
            name_lower: fold_diacritics("Bloc de notas UWP"),
            keywords_lower: extract_app_keywords(
                r"shell:AppsFolder\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App",
                None,
            ),
            path: r"shell:AppsFolder\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".to_string(),
            is_uwp: true,
            is_pinned: false,
        };
        let chrome = StartEntry {
            name: "Google Chrome".to_string(),
            name_lower: fold_diacritics("Google Chrome"),
            keywords_lower: extract_app_keywords(
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                None,
            ),
            path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
            is_uwp: false,
            is_pinned: true,
        };

        let apps = vec![chrome, bloc_lnk, bloc_uwp];
        assert_eq!(match_apps(&apps, "notepad"), vec![1, 2]);
        assert_eq!(match_apps(&apps, "notep"), vec![1, 2]);
        assert_eq!(match_apps(&apps, "notepad.exe"), vec![1]);
        assert_eq!(match_apps(&apps, "bloc"), vec![1, 2]);
        assert_eq!(match_apps(&apps, "chrome"), vec![0]);
    }

    #[test]
    fn test_query_ctrl_a_select_all_replace_and_clear() {
        let mut query = "terminal".to_string();
        let mut all_selected = false;

        // Ctrl+A on empty does nothing; on non-empty selects all
        let mut empty = String::new();
        assert!(!query_select_all(&empty, &mut all_selected));
        assert!(!all_selected);

        assert!(query_select_all(&query, &mut all_selected));
        assert!(all_selected);

        // Next printable char replaces entire query and clears selection
        assert!(query_push_char(&mut query, &mut all_selected, 'n', 120));
        assert_eq!(query, "n");
        assert!(!all_selected);

        // Select all + paste replaces entire query
        query = "old query".to_string();
        assert!(query_select_all(&query, &mut all_selected));
        assert!(query_paste(&mut query, &mut all_selected, "notepad", 120));
        assert_eq!(query, "notepad");
        assert!(!all_selected);

        // Select all + Delete clears query
        assert!(query_select_all(&query, &mut all_selected));
        assert!(query_delete(&mut query, &mut all_selected));
        assert!(query.is_empty());
        assert!(!all_selected);

        // Select all + Backspace clears query
        query = "chrome".to_string();
        assert!(query_select_all(&query, &mut all_selected));
        assert!(query_backspace(&mut query, &mut all_selected, false));
        assert!(query.is_empty());
        assert!(!all_selected);
        assert!(!query_backspace(&mut empty, &mut all_selected, false));
    }

    #[test]
    fn test_drag_and_resize_monitor_clamping() {
        let mon = (0, 0, 1920, 1080);
        let virt_x = (0, 1920);
        // Dragging above top of monitor clamps y to 0 (never -61 or -20)
        assert_eq!(
            clamp_drag_position(664, -61, 756, 230, mon, virt_x, 160),
            (664, 0)
        );
        // Dragging past bottom keeps entire palette visible above monitor bottom
        assert_eq!(
            clamp_drag_position(664, 1020, 756, 230, mon, virt_x, 160),
            (664, 850)
        );
        // Horizontal drag keeps at least min_keep_x_px on-screen
        assert_eq!(
            clamp_drag_position(-700, 100, 756, 230, mon, virt_x, 160),
            (-596, 100)
        );
        assert_eq!(
            clamp_drag_position(1900, 100, 756, 230, mon, virt_x, 160),
            (1760, 100)
        );

        // Top-edge resize clamped to monitor top never pulls y to -61 while keeping bottom anchored at 659
        assert_eq!(
            clamp_resized_rect_to_monitor(
                ResizeEdge::Top,
                (664, -61, 756, 720),
                540,
                380,
                mon,
            ),
            (664, 0, 756, 659)
        );
    }

    #[test]
    fn test_resize_grip_contrast_and_scrollbar_with_actions_open() {
        fn blend_over(fg: D2D1_COLOR_F, bg: D2D1_COLOR_F) -> D2D1_COLOR_F {
            let a = fg.a.clamp(0.0, 1.0);
            crate::theme::rgba(
                fg.r * a + bg.r * (1.0 - a),
                fg.g * a + bg.g * (1.0 - a),
                fg.b * a + bg.b * (1.0 - a),
                1.0,
            )
        }

        for dark in [true, false] {
            let pal = palette(AccentPreset::Emerald, dark, 100);
            let footer_surface = blend_over(pal.footer_bg, pal.solid_bg);

            let grip_rest = blend_over(resize_grip_color(dark, false), footer_surface);
            let grip_hot = blend_over(resize_grip_color(dark, true), footer_surface);
            assert!(
                crate::theme::contrast_ratio(grip_rest, footer_surface) >= 3.0,
                "dark={dark}: resize grip rest contrast < 3.0"
            );
            assert!(
                crate::theme::contrast_ratio(grip_hot, footer_surface)
                    > crate::theme::contrast_ratio(grip_rest, footer_surface),
                "dark={dark}: resize grip hover should increase contrast"
            );

            let sb_surface = blend_over(scrollbar_thumb_color(dark), pal.solid_bg);
            assert!(
                crate::theme::contrast_ratio(sb_surface, pal.solid_bg) >= 3.0,
                "dark={dark}: scrollbar contrast < 3.0"
            );
        }

        // Scrollbar stays visible along the left edge of the Actions divider when max_scroll > 0
        let dip_w = 760.0;
        let actions_w = 280.0 + crate::theme::SPACE_MD;
        let list_right_open = dip_w - MARGIN - actions_w;
        let actions_left = dip_w - MARGIN - 280.0;
        let sb = scrollbar_thumb_rect(list_right_open, LIST_TOP, 380.0, 760.0, 120.0)
            .expect("scrollbar must render when total_h > view_h even with Actions open");
        assert!(sb.left > list_right_open && sb.right < actions_left);
        assert!(scrollbar_thumb_rect(list_right_open, LIST_TOP, 380.0, 380.0, 0.0).is_none());

        // Empty search placeholder shifts +4 DIP for the caret when search has focus
        assert!((empty_search_placeholder_left(64.0, false) - 68.0).abs() < 0.01);
        assert!((empty_search_placeholder_left(64.0, true) - 64.0).abs() < 0.01);
    }

    #[test]
    fn test_file_search_helpers_and_matching() {
        assert!(should_skip_scan_dir(".git"));
        assert!(should_skip_scan_dir("node_modules"));
        assert!(should_skip_scan_dir("target"));
        assert!(!should_skip_scan_dir("proyectos"));

        assert_eq!(file_entry_glyph(true, "Documentos"), "\u{E8B7}");
        assert_eq!(file_entry_glyph(false, "captura.png"), "\u{EB9F}");
        assert_eq!(file_entry_glyph(false, "main.rs"), "\u{E943}");
        assert_eq!(file_entry_glyph(false, "contrato.pdf"), "\u{E8A5}");

        let files = vec![
            FileEntry {
                name: "Presupuesto_2026.xlsx".to_string(),
                name_lower: fold_diacritics("Presupuesto_2026.xlsx"),
                path: r"C:\Users\Dany\Documents\Presupuesto_2026.xlsx".to_string(),
                parent_label: "Documentos".to_string(),
                is_dir: false,
            },
            FileEntry {
                name: "tinybar-main".to_string(),
                name_lower: fold_diacritics("tinybar-main"),
                path: r"C:\Users\Dany\Documents\tinybar-main".to_string(),
                parent_label: "Documentos".to_string(),
                is_dir: true,
            },
            FileEntry {
                name: "factura_luz.pdf".to_string(),
                name_lower: fold_diacritics("factura_luz.pdf"),
                path: r"C:\Users\Dany\Downloads\factura_luz.pdf".to_string(),
                parent_label: "Descargas".to_string(),
                is_dir: false,
            },
        ];

        assert!(match_files(&files, "p", 5).is_empty());
        assert_eq!(match_files(&files, "presu", 5), vec![0]);
        assert_eq!(match_files(&files, "main", 5), vec![1]);
        assert_eq!(match_files(&files, "luz descargas", 5), vec![2]);
    }
}
