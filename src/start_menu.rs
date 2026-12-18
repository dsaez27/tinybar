use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM,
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
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SendInput, SetCapture, SetFocus, TrackMouseEvent, INPUT,
    INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, SHGetKnownFolderItem,
    ShellExecuteW, KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, IsWindowVisible,
    KillTimer, LoadCursorW, RegisterClassExW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    IDC_ARROW, IDC_SIZEALL, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_HIDE, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode, PalettePosition, PinnedApp};
use crate::icons::extract_icon_from_path;
use crate::system_info::open_uri;
use crate::theme::palette;

// ---------------------------------------------------------------------------
// Layout (DIPs). Command Palette-style: wide surface, search on top, flat
// navigable list, contextual actions pane (Tab / right click), status footer.
// ---------------------------------------------------------------------------
const MENU_W: f32 = 760.0;
const MENU_H: f32 = 560.0;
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
const WM_MOUSEACTIVATE: u32 = 0x0021;
const MA_ACTIVATE: isize = 1;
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
    Header(String),
    Item(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    PaletteItem(usize),
    Action(usize),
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
    title_fmt: IDWriteTextFormat,
    subtitle_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    avatar_fmt: IDWriteTextFormat,
    all_apps: Vec<StartEntry>,
    pinned_count: usize,
    usage: HashMap<String, u32>,
    items: Vec<PaletteItem>,
    rows: Vec<Row>,
    selected_idx: usize,
    query: String,
    scroll_row: usize,
    keyboard_nav: bool,
    pending_power: Option<FooterBtn>,
    status: Option<String>,
    hovered: Option<HitTarget>,
    tracking_mouse: bool,
    username: String,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    actions_open: bool,
    actions: Vec<String>,
    action_selected: usize,
    anim_start: Instant,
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
}

thread_local! {
    static START_STATE: RefCell<Option<StartMenuState>> = const { RefCell::new(None) };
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
                let lower = fold_diacritics(&name);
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
        if (2..=6).contains(&tld.len())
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

/// Returns (apps, pinned_count). Pinned apps always come first.
fn scan_start_apps(pinned: &[PinnedApp]) -> (Vec<StartEntry>, usize) {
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

fn load_usage() -> HashMap<String, u32> {
    let mut map = HashMap::new();
    if let Ok(text) = fs::read_to_string(usage_path()) {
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
    let text = fs::read_to_string(palette_pos_path()).ok()?;
    let (x, y) = text.trim().split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

fn save_palette_pos(pos: (i32, i32)) {
    let path = palette_pos_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, format!("{},{}", pos.0, pos.1));
}

fn clear_palette_pos() {
    let _ = fs::remove_file(palette_pos_path());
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
    let _ = fs::write(path, text);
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
    if entry.is_uwp {
        launch_entry(entry);
        return;
    }
    let wide: Vec<u16> = Path::new(&entry.path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("runas"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

fn open_containing_folder(entry: &StartEntry) {
    if entry.is_uwp {
        return;
    }
    let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let arg: Vec<u16> = format!("/select,\"{}\"", entry.path)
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

fn run_power_action(btn: FooterBtn) {
    match btn {
        FooterBtn::Settings => crate::request_open_settings(),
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

    fn list_height(&self) -> f32 {
        MENU_H - FOOTER_H - LIST_TOP - LIST_BOTTOM_INSET
    }

    fn actions_width(&self) -> f32 {
        // Panel + its 12px gap from the list
        if self.actions_open {
            ACTION_PANEL_W + crate::theme::SPACE_MD
        } else {
            0.0
        }
    }

    fn list_rect(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: MARGIN,
            top: LIST_TOP,
            right: MENU_W - MARGIN - self.actions_width(),
            bottom: MENU_H - FOOTER_H - LIST_BOTTOM_INSET,
        }
    }

    fn actions_rect(&self) -> D2D_RECT_F {
        let right = MENU_W - MARGIN;
        D2D_RECT_F {
            left: right - ACTION_PANEL_W,
            top: LIST_TOP,
            right,
            bottom: MENU_H - FOOTER_H - LIST_BOTTOM_INSET,
        }
    }

    fn row_height(row: &Row) -> f32 {
        match row {
            Row::Header(_) => HEADER_H,
            Row::Item(_) => ROW_H,
        }
    }

    /// (row_index, y, height) for rows starting at `from`, within the list viewport.
    fn row_positions(&self, from: usize) -> Vec<(usize, f32, f32)> {
        let mut out = Vec::new();
        let mut y = LIST_TOP;
        let bottom = MENU_H - FOOTER_H - LIST_BOTTOM_INSET;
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

    fn ensure_selected_visible(&mut self) {
        let Some(sel_row) = self.selected_row_index() else {
            return;
        };
        if sel_row < self.scroll_row {
            self.scroll_row = sel_row;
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
        self.selected_idx = next as usize;
        self.keyboard_nav = true;
        self.pending_power = None;
        self.status = None;
        self.ensure_selected_visible();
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
        self.rows.push(Row::Header(title.to_string()));
        for it in fresh {
            let idx = self.items.len();
            self.items.push(it);
            self.rows.push(Row::Item(idx));
        }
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
        let q = fold_diacritics(self.query.trim());
        let mut seen: HashSet<String> = HashSet::new();

        if q.is_empty() {
            // Recientes (por uso)
            let mut recent: Vec<usize> = (0..self.all_apps.len())
                .filter(|&i| self.usage.get(&self.all_apps[i].path).copied().unwrap_or(0) > 0)
                .collect();
            recent.sort_by_key(|&i| {
                std::cmp::Reverse(self.usage.get(&self.all_apps[i].path).copied().unwrap_or(0))
            });
            recent.truncate(5);
            let recent_items: Vec<PaletteItem> = recent.iter().map(|&i| self.app_item(i)).collect();
            self.push_section("Recientes", &recent_items, &mut seen);

            // Fijadas
            if self.pinned_count > 0 {
                let pinned: Vec<PaletteItem> =
                    (0..self.pinned_count).map(|i| self.app_item(i)).collect();
                self.push_section("Fijadas", &pinned, &mut seen);
            }

            // Aplicaciones (preview: first screenful right after pins/recents,
            // so apps are visible without scrolling past AI + commands)
            let preview: Vec<PaletteItem> = (0..self.all_apps.len())
                .take(12)
                .map(|i| self.app_item(i))
                .collect();
            self.push_section("Aplicaciones", &preview, &mut seen);

            // IA
            let ai_items: Vec<PaletteItem> = AiProvider::all()
                .iter()
                .map(|&p| PaletteItem {
                    kind: ItemKind::Ai(p),
                    title: format!("Preguntar a {}", p.name()),
                    subtitle: format!("Abrir {} en el navegador", p.name()),
                })
                .collect();
            self.push_section("Inteligencia artificial", &ai_items, &mut seen);

            // Comandos del sistema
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

            // Más aplicaciones (the rest, after the preview above)
            let all: Vec<PaletteItem> =
                (0..self.all_apps.len()).map(|i| self.app_item(i)).collect();
            self.push_section("Más aplicaciones", &all, &mut seen);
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

            // Aplicaciones coincidentes (prefijo, luego subcadena, luego multi-palabra)
            let mut matched: Vec<usize> = Vec::new();
            let mut matched_set: HashSet<usize> = HashSet::new();
            for (i, app) in self.all_apps.iter().enumerate() {
                if app.name_lower.starts_with(&q) && matched_set.insert(i) {
                    matched.push(i);
                }
            }
            for (i, app) in self.all_apps.iter().enumerate() {
                if app.name_lower.contains(&q) && matched_set.insert(i) {
                    matched.push(i);
                }
            }
            let words: Vec<&str> = q.split_whitespace().collect();
            if words.len() > 1 {
                for (i, app) in self.all_apps.iter().enumerate() {
                    if words.iter().all(|w| app.name_lower.contains(w)) && matched_set.insert(i) {
                        matched.push(i);
                    }
                }
            } else if q.len() >= 2 {
                // Acronym / initials tier (e.g. "vsc" -> "Visual Studio Code", "wt" -> "Windows Terminal")
                for (i, app) in self.all_apps.iter().enumerate() {
                    if word_initials(&app.name_lower).starts_with(&q) && matched_set.insert(i) {
                        matched.push(i);
                    }
                }
            }
            let app_items: Vec<PaletteItem> = matched.iter().map(|&i| self.app_item(i)).collect();
            self.push_section("Aplicaciones", &app_items, &mut seen);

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
                let app = &self.all_apps[app_idx];
                if !app.is_uwp {
                    self.actions.push("Abrir como administrador".to_string());
                    self.actions.push("Abrir carpeta contenedora".to_string());
                    self.actions.push("Copiar ruta".to_string());
                }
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
        let start_x = MENU_W - MARGIN - total_w;
        let y = MENU_H - FOOTER_H + (FOOTER_H - btn_h) * 0.5;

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
            let mut y = ar.top + 42.0;
            for (i, _) in self.actions.iter().enumerate() {
                if dip_x >= ar.left && dip_x <= ar.right && dip_y >= y && dip_y <= y + ACTION_ROW_H {
                    return Some(HitTarget::Action(i));
                }
                y += ACTION_STEP;
            }
            return None;
        }
        for (row_idx, y, h) in self.row_positions(self.scroll_row) {
            if dip_y < y || dip_y > y + h {
                continue;
            }
            if let Row::Item(item_idx) = self.rows[row_idx] {
                let lr = self.list_rect();
                if dip_x >= lr.left && dip_x <= lr.right {
                    return Some(HitTarget::PaletteItem(item_idx));
                }
            }
            return None;
        }
        None
    }

    fn note_usage(&mut self, path: &str) {
        *self.usage.entry(path.to_string()).or_insert(0) += 1;
        save_usage(&self.usage);
    }

    /// Activates an item. Returns true when the palette should close.
    fn activate_item(&mut self, item_idx: usize, as_admin: bool) -> bool {
        let Some(item) = self.items.get(item_idx).cloned() else {
            return false;
        };
        self.status = None;
        match item.kind {
            ItemKind::Calc(ref result) => {
                copy_to_clipboard(result);
                true
            }
            ItemKind::Command(btn) => {
                if btn.destructive() && self.pending_power != Some(btn) {
                    self.pending_power = Some(btn);
                    self.status = Some(format!(
                        "Pulsa Enter de nuevo para confirmar: {}",
                        btn.label()
                    ));
                    return false;
                }
                self.pending_power = None;
                run_power_action(btn);
                true
            }
            ItemKind::Quick(qkind, _) => match qkind {
                QuickActionKind::OpenUri(uri) => {
                    open_uri(uri);
                    true
                }
                QuickActionKind::ToggleMute => {
                    crate::system_info::toggle_volume_mute();
                    self.status = Some("Estado de silencio actualizado".to_string());
                    false
                }
                QuickActionKind::SetVolume(pct) => {
                    crate::system_info::set_volume_percent(pct);
                    self.status = Some(format!("Volumen ajustado a {pct}%"));
                    false
                }
                QuickActionKind::ReloadApps => {
                    let (apps, pinned_cnt) = scan_start_apps(&[]);
                    self.all_apps = apps;
                    self.pinned_count = pinned_cnt;
                    self.query.clear();
                    self.rebuild_items();
                    self.status = Some(format!("{} aplicaciones actualizadas", self.all_apps.len()));
                    false
                }
                QuickActionKind::CenterPalette => {
                    clear_palette_pos();
                    self.custom_pos = None;
                    self.status = Some("Posición restablecida (se aplicará al reabrir)".to_string());
                    false
                }
            },
            ItemKind::DirectUri(ref uri) => {
                open_uri(uri);
                true
            }
            ItemKind::Ai(provider) => {
                provider.open(self.query.trim());
                true
            }
            ItemKind::Web(ref prompt) => {
                open_uri(&format!("https://www.google.com/search?q={}", url_encode(prompt)));
                true
            }
            ItemKind::App(app_idx) => {
                let Some(app) = self.all_apps.get(app_idx).cloned() else {
                    return false;
                };
                self.note_usage(&app.path);
                if as_admin {
                    launch_entry_admin(&app);
                } else {
                    launch_entry(&app);
                }
                true
            }
        }
    }

    fn run_action(&mut self, action_idx: usize) -> bool {
        let Some(item) = self.items.get(self.selected_idx).cloned() else {
            return false;
        };
        let Some(action) = self.actions.get(action_idx).cloned() else {
            return false;
        };
        match item.kind {
            ItemKind::App(app_idx) => {
                let Some(app) = self.all_apps.get(app_idx).cloned() else {
                    return false;
                };
                match action.as_str() {
                    "Abrir" => {
                        self.note_usage(&app.path);
                        launch_entry(&app);
                        true
                    }
                    "Abrir como administrador" => {
                        self.note_usage(&app.path);
                        launch_entry_admin(&app);
                        true
                    }
                    "Abrir carpeta contenedora" => {
                        open_containing_folder(&app);
                        true
                    }
                    "Copiar ruta" => {
                        copy_to_clipboard(&app.path);
                        self.status = Some("Ruta copiada al portapapeles".to_string());
                        false
                    }
                    "Copiar nombre" => {
                        copy_to_clipboard(&app.name);
                        self.status = Some("Nombre copiado al portapapeles".to_string());
                        false
                    }
                    _ => false,
                }
            }
            ItemKind::Calc(ref result) => {
                copy_to_clipboard(result);
                true
            }
            ItemKind::Command(_) | ItemKind::Quick(_, _) | ItemKind::DirectUri(_) => {
                self.activate_item(self.selected_idx, false)
            }
            ItemKind::Ai(provider) => {
                provider.open(self.query.trim());
                true
            }
            ItemKind::Web(ref prompt) => {
                open_uri(&format!("https://www.google.com/search?q={}", url_encode(prompt)));
                true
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

        // Preload icons for visible app rows
        for (row_idx, _, _) in self.row_positions(self.scroll_row) {
            if let Row::Item(item_idx) = self.rows[row_idx] {
                if let Some(PaletteItem {
                    kind: ItemKind::App(app_idx),
                    ..
                }) = self.items.get(item_idx)
                {
                    let path = self.all_apps[*app_idx].path.clone();
                    if !self.bitmaps.contains_key(&path) {
                        let bmp =
                            extract_icon_from_path(&path).and_then(|rgba| rgba.to_d2d_bitmap(&self.rt));
                        self.bitmaps.insert(path, bmp);
                    }
                }
            }
        }

        let (eff_mat, eff_op) = backdrop::popup_backdrop_params(self.material, self.glass_opacity);
        let pal = palette(self.accent, dark, eff_op);
        unsafe {
            self.rt.BeginDraw();

            if eff_mat == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(eff_mat) {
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

            // Keyboard hint chips (right-aligned inside the search pill, centered text)
            let hints = [("↵ Enter", 66.0_f32), ("Tab", 42.0_f32), ("Esc", 40.0_f32)];
            let chip_gap = crate::theme::SPACE_SM;
            let chip_total: f32 = hints.iter().map(|(_, cw)| *cw).sum::<f32>()
                + chip_gap * (hints.len() as f32 - 1.0);
            let chips_x = w - MARGIN - crate::theme::SPACE_MD - chip_total;

            let text_rect = D2D_RECT_F {
                left: MARGIN + crate::theme::SPACE_MD + crate::theme::SPACE_XXL + crate::theme::SPACE_SM,
                top: SEARCH_TOP,
                right: chips_x - crate::theme::SPACE_MD,
                bottom: SEARCH_TOP + SEARCH_H,
            };
            if self.query.is_empty() {
                draw_text(
                    &self.rt,
                    &self.search_fmt,
                    "Buscar aplicaciones, comandos o pregunta a la IA…",
                    text_rect,
                    &muted_brush,
                    true,
                );
            } else {
                let shown = format!("{}|", self.query);
                draw_text(&self.rt, &self.search_fmt, &shown, text_rect, &fg_brush, true);
            }

            // Keyboard hints inside the search pill (right side, centered with hairline border)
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

            // 2. Palette list
            let lr = self.list_rect();
            if self.items.is_empty() {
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
            } else {
                for (row_idx, y, row_h) in self.row_positions(self.scroll_row) {
                    match &self.rows[row_idx] {
                        Row::Header(label) => {
                            // Avoid orphaned section header at the bottom without its first item visible
                            if y + row_h + ROW_H > lr.bottom {
                                continue;
                            }
                            draw_text(
                                &self.rt,
                                &self.header_fmt,
                                &label.to_uppercase(),
                                D2D_RECT_F {
                                    left: lr.left + crate::theme::SPACE_LG,
                                    top: y,
                                    right: lr.right - crate::theme::SPACE_SM,
                                    bottom: y + row_h,
                                },
                                &muted_brush,
                                true,
                            );
                        }
                        Row::Item(item_idx) => {
                            let item = &self.items[*item_idx];
                            let r = D2D_RECT_F {
                                left: lr.left + crate::theme::SPACE_XS,
                                top: y + 3.0,
                                right: lr.right - crate::theme::SPACE_XS,
                                bottom: y + row_h - 3.0,
                            };
                            let is_hovered = self.hovered == Some(HitTarget::PaletteItem(*item_idx));
                            let is_selected = *item_idx == self.selected_idx;
                            // Selection always visible (calm Arke/Fluent 2: soft fill + crisp left bar)
                            if is_selected || is_hovered {
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: r,
                                    radiusX: crate::theme::RADIUS_MD,
                                    radiusY: crate::theme::RADIUS_MD,
                                };
                                self.rt.FillRoundedRectangle(&rr, &hover_brush);
                                if is_selected {
                                    let bar = D2D1_ROUNDED_RECT {
                                        rect: D2D_RECT_F {
                                            left: r.left,
                                            top: r.top + crate::theme::SPACE_MD,
                                            right: r.left + 3.0,
                                            bottom: r.bottom - crate::theme::SPACE_MD,
                                        },
                                        radiusX: 1.5,
                                        radiusY: 1.5,
                                    };
                                    self.rt.FillRoundedRectangle(&bar, &accent_brush);
                                }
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
                            }

                            // Title + subtitle (12px tile gap, 8px text inset)
                            let text_x = tile_x + TILE_SIZE + crate::theme::SPACE_MD;
                            draw_text(
                                &self.rt,
                                &self.title_fmt,
                                &item.title,
                                D2D_RECT_F {
                                    left: text_x,
                                    top: r.top + crate::theme::SPACE_SM,
                                    right: r.right - 36.0,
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
                                    right: r.right - 36.0,
                                    bottom: r.bottom - crate::theme::SPACE_SM,
                                },
                                &muted_brush,
                                true,
                            );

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

                // Subtle scrollbar indicator (3px slim, soft alpha so it never fights the Actions divider)
                let total_h: f32 = self.rows.iter().map(Self::row_height).sum();
                let view_h = self.list_height();
                if total_h > view_h {
                    let scrolled: f32 = self
                        .rows
                        .iter()
                        .take(self.scroll_row)
                        .map(Self::row_height)
                        .sum();
                    let thumb_h = (view_h * (view_h / total_h)).clamp(28.0, view_h);
                    let max_scroll = (total_h - view_h).max(1.0);
                    let ratio = (scrolled / max_scroll).clamp(0.0, 1.0);
                    let ty = lr.top + ratio * (view_h - thumb_h);
                    let sb_col = if self.dark {
                        D2D1_COLOR_F {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: 0.22,
                        }
                    } else {
                        D2D1_COLOR_F {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.20,
                        }
                    };
                    if let Ok(sb_brush) = self.rt.CreateSolidColorBrush(&sb_col, None) {
                        let sb_rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: lr.right + 4.0,
                                top: ty,
                                right: lr.right + 7.0,
                                bottom: ty + thumb_h,
                            },
                            radiusX: 1.5,
                            radiusY: 1.5,
                        };
                        self.rt.FillRoundedRectangle(&sb_rr, &sb_brush);
                    }
                }
            }

            // 3. Actions pane (Tab / right click)
            if self.actions_open {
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

                let mut y = panel.rect.top + 42.0;
                for (i, action) in self.actions.iter().enumerate() {
                    let rect = D2D_RECT_F {
                        left: panel.rect.left + crate::theme::SPACE_SM,
                        top: y,
                        right: panel.rect.right - crate::theme::SPACE_SM,
                        bottom: y + ACTION_ROW_H,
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
                            let bar = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: rect.left,
                                    top: rect.top + 10.0,
                                    right: rect.left + 3.0,
                                    bottom: rect.bottom - 10.0,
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
                    y += ACTION_STEP;
                }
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

            draw_text(
                &self.rt,
                &self.subtitle_fmt,
                &self.username,
                D2D_RECT_F {
                    left: MARGIN + 36.0,
                    top: footer_y + (FOOTER_H - 20.0) * 0.5,
                    right: 170.0,
                    bottom: footer_y + (FOOTER_H - 20.0) * 0.5 + 20.0,
                },
                &fg_brush,
                true,
            );

            let center_text = if let Some(status) = &self.status {
                status.clone()
            } else if self.actions_open {
                "Enter ejecutar acción · Esc volver".to_string()
            } else if self.pending_power.is_some() {
                "Enter de nuevo para confirmar".to_string()
            } else {
                "↑↓ navegar · Enter abrir · Tab acciones · Esc cerrar".to_string()
            };
            let center_brush = if self.status.is_some() || self.pending_power.is_some() {
                &accent_brush
            } else {
                &muted_brush
            };
            draw_text(
                &self.rt,
                &self.subtitle_fmt,
                &center_text,
                D2D_RECT_F {
                    left: 180.0,
                    top: footer_y,
                    right: w - MARGIN - 212.0 - crate::theme::SPACE_LG,
                    bottom: h,
                },
                center_brush,
                true,
            );

            for (btn, r) in self.footer_buttons() {
                let is_hov = self.hovered == Some(HitTarget::Footer(btn));
                let is_pending = self.pending_power == Some(btn);
                if is_hov || is_pending {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: crate::theme::RADIUS_SM + 2.0,
                        radiusY: crate::theme::RADIUS_SM + 2.0,
                    };
                    let b = if btn.destructive() || is_pending {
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
                let mut was_dragging = false;
                START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            was_dragging = st.dragging;
                            st.drag_armed = false;
                            st.dragging = false;
                            st.anim_running = false;
                        }
                    }
                });
                if was_dragging {
                    let _ = ReleaseCapture();
                }
                let _ = KillTimer(hwnd, TIMER_START_ANIM);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_START_ANIM {
                // Invariant 1 (AGENTS.md): extract params, drop borrow, then Win32
                let mut pending: Option<(i32, i32, bool)> = None;
                START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let t =
                                (st.anim_start.elapsed().as_secs_f32() / 0.145).clamp(0.0, 1.0);
                            let eased = 1.0 - (1.0 - t).powi(3);
                            let cur_y = st.target_y
                                + ((1.0 - eased) * st.slide_px as f32).round() as i32;
                            let done = t >= 1.0;
                            if done {
                                st.anim_running = false;
                            }
                            pending = Some((st.target_x, cur_y, done));
                        }
                    }
                });
                if let Some((tx, cy, done)) = pending {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        tx,
                        cy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    if done {
                        let _ = KillTimer(hwnd, TIMER_START_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let mut resize_dims: Option<(i32, i32, i32, i32)> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if new_dpi >= 96 {
                            st.dpi = new_dpi as f32;
                            let sc = st.scale();
                            let px_w = (MENU_W * sc).round() as u32;
                            let px_h = (MENU_H * sc).round() as u32;
                            st.rt.SetDpi(new_dpi as f32, new_dpi as f32);
                            let _ = st.rt.Resize(&D2D_SIZE_U {
                                width: px_w,
                                height: px_h,
                            });
                            resize_dims = Some((st.target_x, st.target_y, px_w as i32, px_h as i32));
                        }
                    }
                }
            });
            if let Some((tx, ty, pw, ph)) = resize_dims {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, tx, ty, pw, ph, SWP_NOACTIVATE);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            // Invariant 1 (AGENTS.md): SetWindowPos only after dropping the borrow
            let mut pending_move: Option<(i32, i32)> = None;
            let mut began_drag = false;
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
                        if st.drag_armed && !st.dragging {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            if (cur.x - st.drag_start_x).abs() >= 5
                                || (cur.y - st.drag_start_y).abs() >= 5
                            {
                                st.dragging = true;
                                st.anim_running = false;
                                began_drag = true;
                            }
                        }
                        if st.dragging {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                            let nx = (cur.x - st.drag_off_x)
                                .clamp(vx - (MENU_W as i32 - 160), vx + vw - 160);
                            let ny = (cur.y - st.drag_off_y).clamp(vy - 20, vy + vh - 60);
                            st.target_x = nx;
                            st.target_y = ny;
                            pending_move = Some((nx, ny));
                        } else {
                            let sc = st.scale();
                            let next = st.hit_test(px / sc, py / sc);
                            if next != st.hovered {
                                st.hovered = next;
                                st.keyboard_nav = false;
                                if let Some(HitTarget::PaletteItem(idx)) = next {
                                    st.selected_idx = idx;
                                    if st.actions_open {
                                        st.refresh_actions();
                                    }
                                }
                                st.request_paint();
                            }
                        }
                    }
                }
            });
            if began_drag {
                let _ = SetCapture(hwnd);
                let _ = KillTimer(hwnd, TIMER_START_ANIM);
                let _ = SetCursor(LoadCursorW(None, IDC_SIZEALL).unwrap_or_default());
            }
            if let Some((nx, ny)) = pending_move {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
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
                        let max_row = st.rows.len().saturating_sub(1);
                        if delta < 0 && st.scroll_row < max_row {
                            st.scroll_row = (st.scroll_row + 3).min(max_row);
                            st.request_paint();
                        } else if delta > 0 && st.scroll_row > 0 {
                            st.scroll_row = st.scroll_row.saturating_sub(3);
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            force_foreground(hwnd);
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let dip_x = px / sc;
                        let dip_y = py / sc;
                        // Arm drag only if user presses in the search header and moves >= 5px,
                        // so a normal click focuses the search bar without showing drag cursors.
                        if (MARGIN..=MENU_W - MARGIN).contains(&dip_x)
                            && (SEARCH_TOP..=SEARCH_TOP + SEARCH_H).contains(&dip_y)
                        {
                            let mut cur = POINT::default();
                            let _ = GetCursorPos(&mut cur);
                            st.drag_start_x = cur.x;
                            st.drag_start_y = cur.y;
                            st.drag_off_x = cur.x - st.target_x;
                            st.drag_off_y = cur.y - st.target_y;
                            st.drag_armed = true;
                            st.dragging = false;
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
            let mut launch: Option<usize> = None;
            let mut run_action_idx: Option<usize> = None;
            let mut was_dragging = false;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        st.drag_armed = false;
                        if st.dragging {
                            st.dragging = false;
                            st.custom_pos = Some((st.target_x, st.target_y));
                            save_palette_pos((st.target_x, st.target_y));
                            was_dragging = true;
                        } else {
                            match st.hit_test(px / sc, py / sc) {
                                Some(HitTarget::PaletteItem(idx)) => {
                                    st.selected_idx = idx;
                                    st.pending_power = None;
                                    launch = Some(idx);
                                }
                                Some(HitTarget::Action(idx)) => {
                                    run_action_idx = Some(idx);
                                }
                                Some(HitTarget::Footer(btn)) => {
                                    if btn.destructive() && st.pending_power != Some(btn) {
                                        st.pending_power = Some(btn);
                                        st.status = Some(format!(
                                            "Pulsa de nuevo para confirmar: {}",
                                            btn.label()
                                        ));
                                        st.request_paint();
                                    } else {
                                        st.pending_power = None;
                                        footer_act = Some(btn);
                                    }
                                }
                                None => {
                                    if st.actions_open || st.pending_power.is_some() {
                                        st.actions_open = false;
                                        st.pending_power = None;
                                        st.request_paint();
                                    }
                                }
                            }
                        }
                    }
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
                let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
                return LRESULT(0);
            }
            if let Some(idx) = launch {
                let should_close = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.activate_item(idx, false)
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                });
                if should_close {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            if let Some(st) = b.as_ref() {
                                st.request_paint();
                            }
                        }
                    });
                }
            } else if let Some(act) = run_action_idx {
                let should_close = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.run_action(act)
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                });
                if should_close {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.actions_open = false;
                                st.request_paint();
                            }
                        }
                    });
                }
            } else if let Some(btn) = footer_act {
                let _ = ShowWindow(hwnd, SW_HIDE);
                run_power_action(btn);
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.actions_open {
                            st.actions_open = false;
                            st.request_paint();
                            return;
                        }
                        let sc = st.scale();
                        if let Some(HitTarget::PaletteItem(idx)) = st.hit_test(px / sc, py / sc) {
                            st.selected_idx = idx;
                            st.open_actions();
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let mut exec_power: Option<FooterBtn> = None;
            let mut close_now = false;
            let mut activate_selected = false;
            let mut activate_admin = false;
            let mut run_action: Option<usize> = None;
            START_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if vk == VK_ESCAPE.0 {
                            if st.actions_open {
                                st.actions_open = false;
                                st.request_paint();
                            } else if st.pending_power.is_some() {
                                st.pending_power = None;
                                st.status = None;
                                st.request_paint();
                            } else if !st.query.is_empty() {
                                st.query.clear();
                                st.rebuild_items();
                                st.request_paint();
                            } else {
                                close_now = true;
                            }
                        } else if st.actions_open && vk == VK_TAB.0 {
                            st.actions_open = false;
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
                        } else if st.actions_open && (vk == VK_RETURN.0) {
                            run_action = Some(st.action_selected);
                        } else if vk == VK_RETURN.0 {
                            let ctrl_down = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
                            if ctrl_down {
                                st.open_actions();
                                st.request_paint();
                            } else if st.pending_power.is_some() {
                                exec_power = st.pending_power.take();
                                st.status = None;
                            } else if !st.items.is_empty() {
                                activate_selected = true;
                                activate_admin = false;
                                // Ctrl detection above already handled actions; Alt+Enter = admin
                                let alt_down =
                                    unsafe { GetAsyncKeyState(0x12) < 0 }; // VK_MENU
                                if alt_down {
                                    activate_admin = true;
                                }
                            }
                        } else if vk == VK_BACK.0 {
                            st.pending_power = None;
                            if st.actions_open {
                                st.actions_open = false;
                                st.request_paint();
                            } else if !st.query.is_empty() {
                                let ctrl_down =
                                    unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
                                if ctrl_down {
                                    // Ctrl+Backspace: delete trailing spaces then last word
                                    while st.query.ends_with(char::is_whitespace) {
                                        st.query.pop();
                                    }
                                    while let Some(last) = st.query.chars().last() {
                                        if last.is_whitespace() {
                                            break;
                                        }
                                        st.query.pop();
                                    }
                                } else {
                                    st.query.pop();
                                }
                                st.rebuild_items();
                                st.request_paint();
                            }
                        } else if vk == 0x56 && unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 }
                        {
                            // Ctrl+V: paste clipboard text into search bar
                            if !st.actions_open {
                                if let Some(clip) = read_from_clipboard() {
                                    st.pending_power = None;
                                    st.status = None;
                                    let avail = 120usize.saturating_sub(st.query.chars().count());
                                    st.query.extend(clip.chars().take(avail));
                                    st.rebuild_items();
                                    st.request_paint();
                                }
                            }
                        } else if vk == 0x55 && unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 }
                        {
                            // Ctrl+U: clear search bar
                            if !st.query.is_empty() {
                                st.pending_power = None;
                                st.status = None;
                                st.query.clear();
                                st.rebuild_items();
                                st.request_paint();
                            }
                        } else if vk == VK_DOWN.0 {
                            st.move_selection(1);
                            st.request_paint();
                        } else if vk == VK_UP.0 {
                            st.move_selection(-1);
                            st.request_paint();
                        } else if vk == VK_NEXT.0 {
                            st.move_selection(8);
                            st.request_paint();
                        } else if vk == VK_PRIOR.0 {
                            st.move_selection(-8);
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
            if let Some(btn) = exec_power {
                let _ = ShowWindow(hwnd, SW_HIDE);
                run_power_action(btn);
            } else if activate_selected {
                activate_admin = activate_admin && {
                    // Only apps support admin launch; others ignore the flag
                    let is_app = START_STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            b.as_ref()
                                .and_then(|st| st.items.get(st.selected_idx))
                                .map(|it| matches!(it.kind, ItemKind::App(_)))
                                .unwrap_or(false)
                        } else {
                            false
                        }
                    });
                    is_app
                };
                let should_close = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let idx = st.selected_idx;
                            st.activate_item(idx, activate_admin)
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                });
                if should_close {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(b) = cell.try_borrow() {
                            if let Some(st) = b.as_ref() {
                                st.request_paint();
                            }
                        }
                    });
                }
            } else if let Some(act) = run_action {
                let should_close = START_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.run_action(act)
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                });
                if should_close {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else {
                    START_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.actions_open = false;
                                st.request_paint();
                            }
                        }
                    });
                }
            } else if close_now {
                let _ = ShowWindow(hwnd, SW_HIDE);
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
                                if !st.actions_open && st.query.chars().count() < 120 {
                                    st.pending_power = None;
                                    st.status = None;
                                    st.query.push(c);
                                    st.rebuild_items();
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

        backdrop::apply_popup_backdrop(hwnd, material, BarMode::Floating, dark, glass_opacity);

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

        let (all_apps, pinned_count) = scan_start_apps(pinned);
        let usage = load_usage();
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
                title_fmt,
                subtitle_fmt,
                icon_fmt,
                avatar_fmt,
                all_apps,
                pinned_count,
                usage,
                items: Vec::new(),
                rows: Vec::new(),
                selected_idx: 0,
                query: String::new(),
                scroll_row: 0,
                keyboard_nav: false,
                pending_power: None,
                status: None,
                hovered: None,
                tracking_mouse: false,
                username,
                bitmaps: HashMap::new(),
                actions_open: false,
                actions: Vec::new(),
                action_selected: 0,
                anim_start: Instant::now(),
                anim_running: false,
                target_x: 0,
                target_y: 0,
                slide_px: 14,
                palette_position: PalettePosition::Centered,
                custom_pos: load_palette_pos(),
                drag_armed: false,
                drag_start_x: 0,
                drag_start_y: 0,
                dragging: false,
                drag_off_x: 0,
                drag_off_y: 0,
            });
        });
    }
}

#[allow(dead_code)]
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
                backdrop::apply_popup_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);
                st.request_paint();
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
    ensure_initialized(material, accent, glass_opacity, dark, pinned);

    let mut hide_hwnd: Option<HWND> = None;
    let show_params: Option<(HWND, i32, i32, i32, i32)> = START_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                hide_hwnd = Some(st.hwnd);
                let _ = st.rt.Resize(&D2D_SIZE_U {
                    width: 1,
                    height: 1,
                });
                if st.bitmaps.len() > 64 {
                    st.bitmaps.clear();
                }
                return None;
            }

            let dpi = (GetDpiForWindow(st.hwnd) as f32).max(96.0);
            // Independent overlay: scale comes from DPI only, never from bar height
            let ui_scale = 1.0_f32;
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
            backdrop::apply_popup_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);

            st.query.clear();
            st.hovered = None;
            st.keyboard_nav = false;
            st.pending_power = None;
            st.status = None;
            st.actions_open = false;
            st.rebuild_items();

            // Independent centered overlay (Command Palette style), NOT anchored
            // to the bar: the anchor point only selects which monitor to center on.
            let slide_px = (10.0 * scale).round() as i32;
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
                // Where the user last dropped the palette (clamped to virtual screen)
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                (
                    cx0.clamp(vx - (px_w - 160), vx + vw - 160),
                    cy0.clamp(vy - 20, vy + vh - 60),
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
            st.anim_running = true;

            Some((st.hwnd, x, y + slide_px, px_w, px_h))
        }
    });

    if let Some(hwnd) = hide_hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            force_foreground(hwnd);
            SetTimer(hwnd, TIMER_START_ANIM, 8, None);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

/// Turns a raw `.lnk` path into a clean, user-friendly subtitle (parent folder or generic label).
fn clean_shortcut_subtitle(path: &str) -> String {
    let lower = path.to_lowercase();
    if let Some(pos) = lower.find("start menu\\programs\\") {
        let rel = &path[pos + "start menu\\programs\\".len()..];
        if let Some(slash) = rel.find('\\') {
            let folder = rel[..slash].trim();
            if !folder.is_empty() {
                return format!("Aplicación · {folder}");
            }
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
}
